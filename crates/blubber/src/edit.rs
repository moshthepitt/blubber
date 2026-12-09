//! Exclusive account roots with checked lifecycle and short read borrows.

use crate::storage::Backend as Resize;
use blubber_core::raw::{InlinePath, ListEdit, Plan, Step};
use blubber_core::{checked_u32, CheckedLayout, Layout, Span};

use crate::{CommitInfo, Error, ErrorKind, Result, RootSchema, Schema, View};

// Keep the full comparison out of the ingress pointer fast path.
#[cold]
#[inline(never)]
fn same_words(left: &[u32], right: &[u32]) -> bool {
    left == right
}

#[path = "indexed_walk.rs"]
pub(crate) mod indexed_walk;

#[path = "edit/list_pass.rs"]
pub(crate) mod list_pass;

#[path = "edit/bulk_pass.rs"]
mod bulk_pass;

#[path = "edit/retain_pass.rs"]
mod retain_pass;

/// Owns an initializer and its measured length across preflight and encoding.
/// The input cannot be replaced after measurement.
pub struct MeasuredInit<'i, S: Schema> {
    prepared: blubber_core::encoding_replay::Prepared<InitSource<'i, S>>,
}

// Typed projection only. The marker contract supplies purity for covered
// graphs; default-false callbacks retain every call through Prepared::replay.
struct InitSource<'i, S: Schema> {
    init: S::Init<'i>,
}

impl<S: Schema> blubber_core::encoding_replay::Input for InitSource<'_, S> {
    #[inline(always)]
    fn measure(&self) -> Result<u32> {
        S::measure(&self.init)
    }

    #[inline(always)]
    fn encode(&self, destination: &mut [u8]) {
        S::encode(&self.init, destination);
    }
}

impl<'i, S: Schema> MeasuredInit<'i, S> {
    /// Measures and retains the exact initializer.
    pub fn new(init: S::Init<'i>) -> Result<Self> {
        let prepared = blubber_core::encoding_replay::Prepared::new(InitSource::<S> { init })?;
        Ok(Self { prepared })
    }

    /// Checks the envelope plus measured payload length.
    pub fn used(&self) -> Result<u32> {
        crate::schema::checked_add(12, self.prepared.measured_len())
    }

    /// Rejects a payload below the schema minimum.
    pub fn check_minimum(&self) -> Result<()> {
        if self.prepared.measured_len() < S::MIN_SIZE {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        Ok(())
    }
}

/// An exclusive account session, borrowing its storage rather than its bytes.
///
/// Reads borrow the current storage briefly, so reserve may safely relocate it
/// after those reads end. Generated account handles wrap this shared engine.
#[repr(C)]
pub(crate) struct AccountEdit<'a> {
    path_error: Option<ErrorKind>,
    // Keep policy in prefix padding, retaining the original hot-field offsets.
    // Authenticated history never supplies a full-validation certificate.
    lazy: bool,
    store: &'a mut dyn Resize,
    layout: CheckedLayout<'static>,
    minimum: u32,
    discriminator: [u8; 8],
    selected: CheckedLayout<'static>,
    path: InlinePath,
    root: bool,
    ingress: Option<ValidatedIngress>,
    fixed_offset: Offset,
    exact_end: u32,
}

// Affine evidence: only full validation creates this token. Reborrowing moves
// it into the child and leaves the parent empty. Every mutable storage access
// destroys it, so no retained parent can certify bytes changed by a child.
struct ValidatedIngress;

#[derive(Clone, Copy)]
enum Offset {
    Fixed(u32),
    Tail(u32),
    Exact(u32),
    Unknown,
}
impl Offset {
    #[inline(always)]
    fn base(self) -> Option<u32> {
        match self {
            Self::Fixed(x) | Self::Tail(x) => Some(x),
            Self::Exact(_) | Self::Unknown => None,
        }
    }
    #[inline(always)]
    fn fixed(self) -> Option<u32> {
        match self {
            Self::Fixed(x) => Some(x),
            _ => None,
        }
    }
    // Affine evidence for variable spans: moving into a reborrow clears the
    // parent so a child resize can never leave a stale span on the parent.
    #[inline(always)]
    fn take_for_reborrow(&mut self) -> Self {
        match *self {
            Self::Exact(start) => {
                *self = Self::Unknown;
                Self::Exact(start)
            }
            other => other,
        }
    }
    #[inline(always)]
    fn clear_exact(&mut self) {
        if matches!(self, Self::Exact(_)) {
            *self = Self::Unknown;
        }
    }
    #[inline(always)]
    fn field(self, parent: CheckedLayout<'static>, fixed: Option<u32>) -> Self {
        if let (Some(base), Some(offset)) = (self.base(), fixed) {
            return base.checked_add(offset).map_or(Self::Unknown, Self::Fixed);
        }
        if let Self::Tail(base) = self {
            if parent.header(0) == 9 && parent.header(4) == 1 {
                #[cfg(all(test, feature = "derive"))]
                crate::edit_routes::hit(0);
                return base
                    .checked_add(parent.header(1))
                    .map_or(Self::Unknown, Self::Tail);
            }
        }
        Self::Unknown
    }
}

macro_rules! source_result {
    ($edit:expr, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => return Err($edit.source_error(error)),
        }
    };
}

impl<'a> AccountEdit<'a> {
    #[inline(always)]
    pub(crate) fn is_lazy(&self) -> bool {
        self.lazy
    }

    pub(crate) fn check_open(&self) -> Result<()> {
        check_state(self.store, false)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn source_error(&mut self, error: Error) -> Error {
        if self.lazy {
            let mut poisoned = false;
            let _: Result<()> = list_pass::source(Err(error), &mut poisoned);
            if poisoned {
                self.store.set_poisoned(true);
            }
        }
        error
    }

    /// Opens an account, checking state and its envelope without scanning data.
    ///
    /// Trust requires bytes written by this program through blubber, with owner
    /// and discriminator checked. Edits check only touched structure; malformed
    /// directories can alias siblings within the account.
    #[doc(hidden)]
    #[inline(always)]
    pub fn load_trusted<S: RootSchema>(
        store: &'a mut dyn Resize,
        discriminator: [u8; 8],
    ) -> Result<Self> {
        View::load_trusted::<S>(store.read_admission(false)?, discriminator)?;
        // A shared mutable temporary adds SBF v0 instructions to native edits.
        #[cfg(not(feature = "verify-on-load"))]
        {
            // control: lazy-ingress
            Ok(Self::new::<S>(store, discriminator, true))
        }
        #[cfg(feature = "verify-on-load")]
        {
            let mut edit = Self::new::<S>(store, discriminator, false);
            edit.ingress = Some(ValidatedIngress);
            Ok(edit)
        }
    }

    /// Fully validates an account, clearing poison only after validation passes.
    ///
    /// This is the recovery path after an interrupted host encoding. Invalid
    /// bytes leave the poison flag set; a closed session cannot be reopened.
    #[doc(hidden)]
    #[inline(always)]
    pub fn load<S: RootSchema>(store: &'a mut dyn Resize, discriminator: [u8; 8]) -> Result<Self> {
        validate_load::<S>(store, discriminator)?;
        let mut edit = Self::new::<S>(store, discriminator, false);
        edit.ingress = Some(ValidatedIngress);
        Ok(edit)
    }

    /// Initializes uninitialized storage after completing all fallible checks.
    ///
    /// A short or empty zero discriminator prefix is accepted, allowing an
    /// empty Vec to grow. Any nonzero identity byte is `AlreadyInitialized` at
    /// zero. Success zeroes spare storage and publishes the envelope last.
    /// Errors before encoding preserve bytes, length and poison state. An
    /// unexpected encoder panic leaves the store poisoned.
    #[doc(hidden)]
    pub fn initialize<S: RootSchema>(
        store: &'a mut dyn Resize,
        discriminator: [u8; 8],
        init: S::Init<'_>,
    ) -> Result<Self> {
        check_state(store, false)?;
        let root_len = S::measure(&init)?;
        Self::initialize_encoding::<S>(store, discriminator, InitSource { init }, root_len)
    }

    pub(crate) fn initialize_measured<S: RootSchema>(
        store: &'a mut dyn Resize,
        discriminator: [u8; 8],
        measured: MeasuredInit<'_, S>,
    ) -> Result<Self> {
        check_state(store, false)?;
        let policy = blubber_core::encoding_publication::init_policy(
            crate::product::markers::<S>(),
            false,
            cfg!(feature = "verify-on-load"),
        );
        let (source, root_len) = if policy.replay {
            measured.prepared.replay()?
        } else {
            measured.prepared.into_measured()
        };
        Self::initialize_encoding::<S>(store, discriminator, source, root_len)
    }

    fn initialize_encoding<S: RootSchema>(
        store: &'a mut dyn Resize,
        discriminator: [u8; 8],
        source: InitSource<'_, S>,
        root_len: u32,
    ) -> Result<Self> {
        let used = crate::schema::checked_add(12, root_len)?;
        if discriminator == [0; 8] {
            return Err(ErrorKind::InvalidSchema.into());
        }
        View::inherited(
            &[],
            Layout::Flat {
                checked: S::__layout(),
            },
            12,
        )?;
        if root_len < S::MIN_SIZE {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        checked_u32(store.storage_len())?;
        if store.bytes().iter().take(8).any(|byte| *byte != 0) {
            return Err(Error::new(ErrorKind::AlreadyInitialized, 0));
        }
        store.check_initialize_resize(used as usize)?;
        if used as usize > store.storage_len() {
            store.resize(used as usize)?;
        }
        store.set_poisoned(true);
        let bytes = store.bytes_mut();
        bytes.fill(0);
        // Measurement and any required replay completed before storage changed.
        blubber_core::encoding_replay::write(&source, bytes, 12, root_len, false)?;
        bytes[..8].copy_from_slice(&discriminator);
        bytes[8..12].copy_from_slice(&used.to_le_bytes());
        #[cfg(feature = "verify-on-load")]
        View::load::<S>(bytes, discriminator)?;
        store.set_poisoned(false);
        #[cfg(feature = "pinocchio")]
        store.mark_initialized(crate::storage::WRITER);
        #[allow(unused_mut)]
        let mut edit = Self::new::<S>(store, discriminator, false);
        #[cfg(not(feature = "verify-on-load"))]
        {
            edit.lazy = edit.store.authenticated();
        }
        #[cfg(feature = "verify-on-load")]
        {
            edit.ingress = Some(ValidatedIngress);
        }
        Ok(edit)
    }

    #[inline(always)]
    fn new<S: RootSchema>(store: &'a mut dyn Resize, discriminator: [u8; 8], lazy: bool) -> Self {
        #[cfg(feature = "pinocchio")]
        store.admit_envelope(crate::storage::WRITER);
        Self {
            store,
            layout: S::__layout(),
            minimum: S::MIN_SIZE,
            discriminator,
            selected: S::__layout(),
            path: InlinePath::new(),
            path_error: None,
            root: true,
            ingress: None,
            lazy,
            fixed_offset: if S::FIXED_SIZE.is_some() {
                Offset::Fixed(0)
            } else {
                Offset::Tail(0)
            },
            exact_end: 0,
        }
    }

    pub(crate) fn verify_root(&self) -> Result<()> {
        if !self.root {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        self.root_view()?.validate()
    }

    fn root_view(&self) -> Result<View<'_>> {
        self.root_view_in(self.store.read_open(false)?)
    }

    #[inline(always)]
    fn root_view_in<'b>(&self, bytes: &'b [u8]) -> Result<View<'b>> {
        View::load_layout(
            bytes,
            self.discriminator,
            Layout::Flat {
                checked: self.layout,
            },
            self.minimum,
        )
    }

    /// Borrows the selected region after checking state, envelope and path.
    ///
    /// A root view checks only its envelope. Fixed prefixes use checked offsets;
    /// other nested views check visited headers and selected adjacent ends.
    /// Full validation checks untouched boundaries, key order and child domains.
    /// No saved byte address survives an edit.
    pub fn view(&self) -> Result<View<'_>> {
        let bytes = self.store.read_open(false)?;
        let root = self.root_view_in(bytes)?;
        self.check_path()?;
        if self.root {
            return Ok(root);
        }
        if let Offset::Tail(offset) = self.fixed_offset {
            let bytes = root
                .bytes()
                .get(offset as usize..)
                .ok_or(ErrorKind::InvalidBoundary)?;
            return View::inherited(
                bytes,
                Layout::Flat {
                    checked: self.selected,
                },
                12 + offset,
            );
        }
        if let Some(offset) = self.fixed_offset.fixed() {
            let end = offset
                .checked_add(self.selected.header(1))
                .ok_or(ErrorKind::ArithmeticOverflow)?;
            let bytes = root
                .bytes()
                .get(offset as usize..end as usize)
                .ok_or(ErrorKind::InvalidBoundary)?;
            return View::inherited(
                bytes,
                Layout::Flat {
                    checked: self.selected,
                },
                12 + offset,
            );
        }
        let span = blubber_core::raw::resolve_local(
            bytes,
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
        )?;
        View::inherited(
            &bytes[span.start as usize..span.end as usize],
            Layout::Flat {
                checked: self.selected,
            },
            span.start,
        )
    }

    // Tail reads need no transported root descriptor. Recheck the current
    // state/envelope before the saved path error, as the general view does.
    #[inline(always)]
    pub(crate) fn read_view(&self) -> Result<View<'_>> {
        if let Offset::Tail(offset) = self.fixed_offset {
            let bytes = self.store.read_open(false)?;
            let used = blubber_core::raw::account_used(bytes, self.discriminator, self.minimum)?;
            self.check_path()?;
            if offset > used - 12 {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            let base = 12 + offset;
            return Ok(View::admitted_flat(
                &bytes[base as usize..used as usize],
                self.selected,
                base,
            ));
        }
        self.view()
    }

    /// Temporarily reborrows this selection, retaining its integer path.
    #[inline(always)]
    pub fn reborrow(&mut self) -> AccountEdit<'_> {
        AccountEdit {
            store: self.store,
            layout: self.layout,
            minimum: self.minimum,
            discriminator: self.discriminator,
            selected: self.selected,
            path: self.path,
            path_error: self.path_error,
            root: self.root,
            ingress: self.ingress.take(),
            lazy: self.lazy,
            fixed_offset: self.fixed_offset.take_for_reborrow(),
            exact_end: self.exact_end,
        }
    }

    #[inline(always)]
    pub(crate) fn set_exact_span(&mut self, span: Span) {
        if self.path_error.is_none() && self.selected.header(0) == 5 {
            self.fixed_offset = Offset::Exact(span.start);
            self.exact_end = span.end;
        }
    }

    /// Appends a declaration ordinal without reading storage.
    ///
    /// Generated depth checks make this infallible for supported schemas.
    /// Misuse records a sticky error reported by the next checked operation.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field(mut self, declaration: u16) -> Self {
        self.select_mut(Step::Field(declaration));
        self
    }

    /// Projects a generated field using its constant wire ordinal and prefix offset.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_static(
        mut self,
        declaration: u16,
        fixed: Option<(u16, u32)>,
        variable: u16,
    ) -> Self {
        self.field_static_mut(declaration, fixed, variable);
        self
    }

    #[inline(always)]
    pub(crate) fn field_static_mut(
        &mut self,
        declaration: u16,
        fixed: Option<(u16, u32)>,
        variable: u16,
    ) {
        if self.path_error.is_none() {
            if let (Some(base), Some((index, offset))) = (self.fixed_offset.base(), fixed) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.root = false;
                    self.fixed_offset = Offset::Fixed(absolute);
                    self.selected = self.selected.child(index as usize, false);
                    return;
                }
            }
        }
        self.root = false;
        self.fixed_offset.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            if let Some((index, offset)) = fixed {
                self.fixed_offset = self.fixed_offset.field(self.selected, Some(offset));
                self.selected = self.selected.child(index as usize, false);
            } else {
                self.fixed_offset = self.fixed_offset.field(self.selected, None);
                self.selected = self.selected.child(variable as usize, true);
            }
        }
    }

    /// Projects a concrete generated field using its certified child metadata.
    ///
    /// Generated callers supply the declared child certificate and its fixed
    /// prefix offset, or `None` for a variable field.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_certified(
        mut self,
        declaration: u16,
        offset: Option<u32>,
        selected: CheckedLayout<'static>,
    ) -> Self {
        self.field_certified_mut(declaration, offset, selected);
        self
    }

    #[inline(always)]
    pub(crate) fn field_certified_mut(
        &mut self,
        declaration: u16,
        offset: Option<u32>,
        selected: CheckedLayout<'static>,
    ) {
        if self.path_error.is_none() {
            if let (Some(base), Some(offset)) = (self.fixed_offset.base(), offset) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.root = false;
                    self.fixed_offset = Offset::Fixed(absolute);
                    self.selected = selected;
                    return;
                }
            }
        }
        self.root = false;
        self.fixed_offset.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            self.fixed_offset = self.fixed_offset.field(self.selected, offset);
            self.selected = selected;
        }
    }

    #[inline(always)]
    pub(crate) fn field_certified_hint_mut(
        &mut self,
        declaration: u16,
        offset: Option<u32>,
        selected: CheckedLayout<'static>,
        tail_prefix: Option<u32>,
    ) {
        if self.path_error.is_none() {
            if let (Some(base), Some(offset)) = (self.fixed_offset.base(), offset) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.root = false;
                    self.fixed_offset = Offset::Fixed(absolute);
                    self.selected = selected;
                    return;
                }
            }
        }
        self.root = false;
        self.fixed_offset.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            self.fixed_offset = match (self.fixed_offset, offset, tail_prefix) {
                (Offset::Tail(base), None, Some(prefix)) => base
                    .checked_add(prefix)
                    .map_or(Offset::Unknown, Offset::Tail),
                _ => Offset::Unknown,
            };
            self.selected = selected;
        }
    }

    #[cfg(not(feature = "max-depth-16"))]
    #[inline(always)]
    pub(crate) fn reborrow_tail_field(
        &mut self,
        declaration: u16,
        selected: CheckedLayout<'static>,
        prefix: u32,
    ) -> AccountEdit<'_> {
        // A live root has an empty path. Build the one-field path directly so
        // the caller can keep the untouched root and its child in separate slots.
        if self.root {
            return AccountEdit {
                path_error: None,
                lazy: self.lazy,
                store: self.store,
                layout: self.layout,
                minimum: self.minimum,
                discriminator: self.discriminator,
                selected,
                path: InlinePath::root_field(declaration),
                root: false,
                ingress: self.ingress.take(),
                fixed_offset: match self.fixed_offset {
                    Offset::Tail(0) => Offset::Tail(prefix),
                    _ => Offset::Unknown,
                },
                exact_end: 0,
            };
        }
        let mut child = self.reborrow();
        child.field_certified_hint_mut(declaration, None, selected, Some(prefix));
        child
    }

    pub(crate) fn index(mut self, index: u32) -> Self {
        self.select_mut(Step::Index(index));
        self
    }

    pub(crate) fn some(mut self) -> Self {
        self.select_mut(Step::Variant(1));
        self
    }

    pub(crate) fn check_path(&self) -> Result<()> {
        self.path_error.map_or(Ok(()), |kind| Err(kind.into()))
    }

    #[inline(always)]
    pub(crate) fn check_index_path(&mut self) -> Result<()> {
        // A discarded child reborrow would consume the ingress certificate.
        self.ingress = None;
        self.fixed_offset.clear_exact();
        if !self.path.can_push() {
            return Err(ErrorKind::DepthExceeded.into());
        }
        self.check_path()?;
        if !matches!(self.selected.header(0), 7 | 8) {
            return Err(ErrorKind::InvalidSchema.into());
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn select_mut(&mut self, step: Step) {
        self.root = false;
        self.fixed_offset.clear_exact();
        if self.path.push(step).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            let parent = self.selected;
            self.fixed_offset = match (parent.header(0), step) {
                (9, Step::Field(id)) => {
                    parent
                        .declaration_index(id)
                        .map_or(Offset::Unknown, |wire| {
                            let fixed = (wire < parent.header(3) as usize)
                                .then(|| parent.field(wire, false).1);
                            self.fixed_offset.field(parent, fixed)
                        })
                }
                _ => Offset::Unknown,
            };
            let child = match (self.selected.header(0), step) {
                (9, Step::Field(id)) => self
                    .selected
                    .declaration_index(id)
                    .map(|wire| {
                        let nf = self.selected.header(3) as usize;
                        self.selected
                            .child(if wire >= nf { wire - nf } else { wire }, wire >= nf)
                    })
                    .ok_or(ErrorKind::IndexOutOfBounds),
                (7 | 8, Step::Index(_)) | (6, Step::Variant(1)) => Ok(self.selected.child(0, true)),
                _ => Err(ErrorKind::InvalidSchema),
            };
            match child {
                Ok(layout) => self.selected = layout,
                Err(kind) => self.path_error = Some(kind),
            }
        }
    }

    pub(crate) fn variant_child(
        mut self,
        tag: u8,
        selected: CheckedLayout<'static>,
    ) -> Result<Self> {
        self.path.push(Step::Variant(tag))?;
        self.root = false;
        self.fixed_offset = Offset::Unknown;
        self.selected = selected;
        Ok(self)
    }

    // The parent view and the collection kernel established the absolute span.
    // Reacquire the storage loan and use the proved overwrite gateway; no byte
    // address or storage guard is detached from this exclusive session.
    #[inline(always)]
    pub(crate) fn fixed_child(
        self,
        span: Span,
        expected: u32,
    ) -> Result<crate::edit_handle::Region<'a>> {
        check_state(self.store, false)?;
        self.check_path()?;
        let child = self.selected.child(0, true);
        let fixed = child.is_fixed();
        if !fixed || span.end.checked_sub(span.start) != Some(expected) {
            return Err(ErrorKind::InvalidSchema.into());
        }
        self.exact_region(span.start, expected, child)
    }

    pub(crate) fn exact_region(
        mut self,
        base: u32,
        width: u32,
        child: CheckedLayout<'static>,
    ) -> Result<crate::edit_handle::Region<'a>> {
        let offset = base.checked_sub(12).ok_or(ErrorKind::InvalidBoundary)?;
        self.ingress = None;
        let access = self.store.exact_access();
        let storage_len = checked_u32(access.bytes.len())?;
        let used = list_pass::source_try!(
            self.lazy,
            blubber_core::read_u32(access.bytes, 8),
            access.poisoned
        );
        let bytes = list_pass::source_try!(
            self.lazy,
            blubber_core::raw::fixed_destination(
                access.bytes,
                self.discriminator,
                self.minimum,
                None,
                offset,
                width,
            ),
            access.poisoned
        );
        Ok(crate::edit_handle::Region {
            bytes,
            poisoned: access.poisoned,
            layout: child,
            base,
            used,
            storage_len,
            policy: crate::edit_handle::WalkPolicy::new(self.lazy),
            error: None,
        })
    }

    #[inline(always)]
    fn fixed_list_tail(&self, expected: u32) -> Option<(u32, CheckedLayout<'static>)> {
        let Offset::Tail(offset) = self.fixed_offset else {
            return None;
        };
        if self.path_error.is_some() || self.selected.header(0) != 7 {
            return None;
        }
        let child = self.selected.child(0, true);
        (child.is_fixed() && child.header(1) == expected).then_some((offset, child))
    }

    #[inline(always)]
    pub(crate) fn borrow_fixed_list(
        &mut self,
        expected: u32,
    ) -> Result<crate::edit_handle::FixedWalk<'_>> {
        if let Some((offset, child)) = self.fixed_list_tail(expected) {
            self.ingress = None;
            #[cfg(all(test, feature = "derive"))]
            crate::edit_routes::hit(1);
            return tail_walk(
                self.store.fixed_access()?,
                &self.lazy,
                self.discriminator,
                self.minimum,
                offset,
                expected,
                child,
            );
        }
        self.reborrow().fixed_list(expected)
    }

    #[inline(always)]
    pub(crate) fn fixed_list(mut self, expected: u32) -> Result<crate::edit_handle::FixedWalk<'a>> {
        if let Offset::Tail(offset) = self.fixed_offset {
            if self.path_error.is_none() && self.selected.header(0) == 7 {
                let child = self.selected.child(0, true);
                let fixed = child.is_fixed();
                if fixed && child.header(1) == expected {
                    #[cfg(all(test, feature = "derive"))]
                    crate::edit_routes::hit(2);
                    return tail_walk(
                        self.store.fixed_access()?,
                        &self.lazy,
                        self.discriminator,
                        self.minimum,
                        offset,
                        expected,
                        child,
                    );
                }
            }
        }
        let root = source_result!(self, self.root_view());
        source_result!(self, self.check_path());
        let used = 12 + root.bytes().len() as u32;
        let view = if let Some(declaration) = self.path.direct_field() {
            source_result!(self, root.field(declaration))
        } else {
            source_result!(self, self.view())
        };
        let header = source_result!(self, view.list_header());
        let width = header.width.ok_or(ErrorKind::InvalidSchema)?;
        if width != expected {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let base = source_result!(
            self,
            view.base()
                .checked_add(4)
                .ok_or_else(|| ErrorKind::ArithmeticOverflow.into())
        );
        let end = view.base() as usize + view.bytes().len();
        let layout = self.selected.child(0, true);
        self.ingress = None;
        let access = self.store.exact_access();
        let storage_len = access.bytes.len() as u32;
        Ok(crate::edit_handle::FixedWalk {
            bytes: &mut access.bytes[base as usize..end],
            poisoned: access.poisoned,
            meta: crate::edit_handle::FixedMeta {
                lazy: crate::edit_handle::WalkPolicy::new(self.lazy),
                layout,
                used,
                storage_len,
                end,
            },
        })
    }

    // Recheck the selector against the root certificate before reusing ingress.
    // Generated hints are public hidden APIs; foreign hints must still scan.
    fn ingress_covers(&self, view: View<'_>) -> bool {
        if self.ingress.is_none() {
            return false;
        }
        let actual = (|| -> Result<View<'_>> {
            let mut actual = self.root_view()?;
            for index in 0..blubber_core::MAX_DEPTH {
                let Some(step) = self.path.step(index)? else {
                    break;
                };
                actual = match step {
                    Step::Field(declaration) => actual.field(declaration)?,
                    Step::Index(index) => match actual.layout().head() {
                        blubber_core::LayoutHead::List { .. } => {
                            actual.list_header()?.element(actual, index)?
                        }
                        blubber_core::LayoutHead::Map { .. } => {
                            actual.map_header()?.value(actual, index)?
                        }
                        _ => return Err(ErrorKind::InvalidSchema.into()),
                    },
                    Step::Variant(tag) => {
                        let (span, child) = actual.relative(blubber_core::raw::resolve_variant(
                            actual.bytes(),
                            &actual.layout(),
                            tag,
                        ))?;
                        actual.child(span, child)?
                    }
                    _ => return Err(ErrorKind::InvalidSchema.into()),
                };
            }
            Ok(actual)
        })();
        let Ok(actual) = actual else {
            return false;
        };
        let Layout::Flat { checked } = actual.layout() else {
            return false;
        };
        // Equal words, root and budget identify the same layout regardless of const addresses.
        actual.base() == view.base()
            && actual.bytes().len() == view.bytes().len()
            && (core::ptr::eq(checked.words(), self.selected.words())
                || same_words(checked.words(), self.selected.words()))
            && checked.root() == self.selected.root()
            && checked.budget() == self.selected.budget()
    }

    #[inline(always)]
    pub(crate) fn fixed_map<K: crate::MapKey>(
        mut self,
        expected: u32,
    ) -> Result<crate::edit_handle::FixedMapWalk<'a>> {
        let view = source_result!(self, self.view());
        let header = source_result!(self, view.map_header());
        if header.width != Some(expected) || header.key_width != K::SIZE {
            return Err(ErrorKind::InvalidSchema.into());
        }
        // Tiny maps cost less to validate directly than to compare ingress identity.
        // control: cursor-scan
        // control: fixed-map-scan
        if !self.lazy && (header.count <= 1 || !self.ingress_covers(view)) {
            #[cfg(all(test, feature = "derive"))]
            crate::edit_routes::hit(3);
            source_result!(
                self,
                view.relative(blubber_core::validate_map_keys(
                    view.bytes(),
                    &view.layout(),
                ))
            );
        }
        let base = source_result!(
            self,
            view.base()
                .checked_add(4)
                .ok_or_else(|| ErrorKind::ArithmeticOverflow.into())
        );
        let end = view.base() as usize + view.bytes().len();
        let Layout::Flat { checked: layout } = header.value else {
            return Err(ErrorKind::InvalidSchema.into());
        };
        let used = source_result!(self, blubber_core::read_u32(self.store.bytes(), 8));
        self.ingress = None;
        let access = self.store.exact_access();
        let storage_len = access.bytes.len() as u32;
        Ok(crate::edit_handle::FixedMapWalk {
            walk: crate::edit_handle::FixedWalk {
                bytes: &mut access.bytes[base as usize..end],
                poisoned: access.poisoned,
                meta: crate::edit_handle::FixedMeta {
                    lazy: crate::edit_handle::WalkPolicy::new(self.lazy),
                    layout,
                    used,
                    storage_len,
                    end,
                },
            },
        })
    }

    #[inline(always)]
    pub(crate) fn set_fixed<T: crate::Fixed>(&mut self, value: &T) -> Option<Result<()>> {
        if self.path_error.is_some() {
            return None;
        }
        let offset = self.fixed_offset.fixed()?;
        Some(self.overwrite_fixed(offset, value))
    }

    #[inline(always)]
    fn overwrite_fixed<T: crate::Fixed>(&mut self, offset: u32, value: &T) -> Result<()> {
        self.with_fixed_destination(offset, T::SIZE, |destination, poisoned| {
            *poisoned = true;
            (*value).encode_into(destination);
            *poisoned = false;
            Ok(())
        })
    }

    #[inline(always)]
    fn with_fixed_destination(
        &mut self,
        offset: u32,
        width: u32,
        write: impl FnOnce(&mut [u8], &mut bool) -> Result<()>,
    ) -> Result<()> {
        self.with_destination::<true>(offset, width, write)
    }

    #[inline(always)]
    fn with_destination<const CHECK_WIDTH: bool>(
        &mut self,
        offset: u32,
        width: u32,
        write: impl FnOnce(&mut [u8], &mut bool) -> Result<()>,
    ) -> Result<()> {
        let access = self.store.fixed_access()?;
        if let Some(kind) = self.path_error {
            return Err(kind.into());
        }
        let root_width = self.layout.is_fixed().then(|| self.layout.header(1));
        if CHECK_WIDTH && self.selected.header(1) != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        self.ingress = None;
        let destination = list_pass::source_try!(
            self.lazy,
            blubber_core::raw::fixed_destination(
                access.bytes,
                self.discriminator,
                self.minimum,
                root_width,
                offset,
                width,
            ),
            access.poisoned
        );
        write(destination, access.poisoned)
    }

    pub(crate) fn replace_measured_tagged<S: Schema>(
        &mut self,
        len: u32,
        value: &S::Init<'_>,
    ) -> Result<()> {
        self.replace_with_policy::<false, true, _>(
            |_| Ok((len, ())),
            |(), bytes| {
                S::encode(value, bytes);
                Ok(())
            },
        )
    }

    pub(crate) fn set_tagged<S: Schema>(&mut self, value: &S::Init<'_>) -> Result<()> {
        if let (Some(width), Some(offset)) = (S::FIXED_SIZE, self.fixed_offset.fixed()) {
            return self.with_fixed_destination(offset, width, |bytes, poisoned| {
                crate::edit_handle::write_fixed_tagged::<S>(bytes, poisoned, value)
            });
        }

        // A root field can use the direct loan for an equal-size write or a tail change.
        if let Some(declaration) = self.path.direct_field() {
            let view = source_result!(self, self.view());
            if matches!(self.fixed_offset, Offset::Tail(_)) {
                source_result!(self, view.admit_tagged());
            }
            let len = S::measure(value)?;
            if self.try_direct_write::<true>(declaration, len as usize, |bytes| {
                S::encode(value, bytes)
            })? {
                return Ok(());
            }
            return self.replace_measured_tagged::<S>(len, value);
        }

        // The local resolver admits the immediate extent before measurement and
        // the detached plan resolves the same path again after growth.
        self.replace_with_policy::<false, true, _>(
            |_| Ok((S::measure(value)?, ())),
            |(), bytes| {
                S::encode(value, bytes);
                Ok(())
            },
        )
    }

    // Resolve before measuring user input. The same exclusive bytes then flow
    // through planning, old-value inspection and the phase-zero transition.
    #[inline(always)]
    pub(crate) fn replace_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<()> {
        self.replace_with_policy::<false, false, I>(measure, |input, destination| {
            encode(input, destination);
            Ok(())
        })
    }

    #[inline(always)]
    pub(crate) fn replace_source_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<()> {
        self.replace_with_policy::<true, false, I>(measure, |input, destination| {
            encode(input, destination);
            Ok(())
        })
    }

    // Fixed fills retain one checked payload loan and never change its extent.
    #[inline(always)]
    pub(crate) fn fill_fixed_list<T: Schema>(&mut self, value: &T::Init<'_>) -> Result<()> {
        let width = T::FIXED_SIZE.ok_or(ErrorKind::InvalidSchema)?;
        if let Some((offset, child)) = self.fixed_list_tail(width) {
            self.ingress = None;
            let access = self.store.edit_access_open()?;
            let limits = (access.hard_limit, access.limit, access.limit_error);
            let walk = tail_walk(
                crate::storage::private::FixedAccess {
                    bytes: access.bytes,
                    poisoned: access.poisoned,
                },
                &self.lazy,
                self.discriminator,
                self.minimum,
                offset,
                width,
                child,
            )?;
            return finish_fixed_list_fill::<T>(value, walk, limits, width);
        }
        self.fill_fixed_list_nested::<T>(value, width)
    }

    #[inline(never)]
    fn fill_fixed_list_nested<T: Schema>(&mut self, value: &T::Init<'_>, width: u32) -> Result<()> {
        check_state(self.store, false)?;
        self.check_path()?;
        let limits = {
            let access = self.store.edit_access();
            (access.hard_limit, access.limit, access.limit_error)
        };
        let walk = self.reborrow().fixed_list(width)?;
        finish_fixed_list_fill::<T>(value, walk, limits, width)
    }

    // Keep batch plans in their own SBF frame when a caller uses several APIs.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn rewrite_with<C: crate::rewrite::FillLayout, I>(
        &mut self,
        measure: impl FnOnce(View<'_>, bool) -> Preparation<(blubber_core::raw::RewritePlan, I)>,
        encode: impl FnOnce(I, &mut blubber_core::raw::RewriteStream<'_>) -> Result<()>,
    ) -> Result<()> {
        check_state(self.store, false)?;
        self.check_path()?;
        // The rewrite resolver selects from the root's real descriptor and path,
        // rather than public projection hints. Exclusive ingress therefore covers
        // the exact view passed to measurement. Consume it before mutable access.
        let admitted = self.ingress.take().is_some();
        self.fixed_offset.clear_exact();
        let lazy = self.lazy;
        crate::rewrite::rewrite_collection_policy(
            self.store,
            lazy,
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
            (self.discriminator, self.minimum),
            #[inline(always)]
            |view| {
                // The typed collection supplies lazy admission; the existing
                // plan still checks the selected descriptor and geometry.
                let fixed_map = lazy && C::FIXED_MAP;
                // control: rewrite-scan
                measure(view, admitted || fixed_map)
            },
            encode,
        )
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn replace_with_policy<const SOURCE: bool, const TAGGED: bool, I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            source_result!(self, self.root_view());
            self.check_path()?;
        }
        let mut stage = EditStage {
            input: None,
            removed: Err(ErrorKind::InvalidPlan.into()),
            encode: Some(encode),
        };
        self.ingress = None;
        self.fixed_offset.clear_exact();
        let access = self.store.edit_access();
        let outcome = stage_replacement::<SOURCE, _, _>(
            self.lazy,
            blubber_core::raw::resolve_account_edit(
                access.bytes,
                self.discriminator,
                self.minimum,
                &Layout::Flat {
                    checked: self.layout,
                },
                &self.path,
            ),
            access.poisoned,
            (access.hard_limit, access.limit, access.limit_error),
            &mut LoanStage {
                data: &mut stage,
                #[cfg(feature = "pinocchio")]
                preflight: access.preflight,
            },
            measure,
        );
        match outcome {
            Ok(Some(plan)) if TAGGED => {
                let input = stage.input.take().ok_or(ErrorKind::InvalidPlan)?;
                let encode = stage.encode.take().ok_or(ErrorKind::InvalidPlan)?;
                self.grow_tagged(plan, |bytes| encode(input, bytes))?;
            }
            Ok(None) => (),
            other => finish_growth(other, self.store, &mut stage)?,
        }
        stage.removed
    }

    #[inline(never)]
    fn grow_tagged(
        &mut self,
        plan: DetachedEdit<'_>,
        encode: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let required = plan.required_storage_len() as usize;
        if let Err(error) = self.store.resize(required) {
            if let DetachedEdit::Subtree(plan) = &plan {
                let access = self.store.edit_access();
                plan.check_detached_error(access.bytes, access.poisoned)?;
            }
            return Err(error);
        }
        let admission = self.view().and_then(View::admit_tagged);
        if let Err(error) = admission {
            let error = self.source_error(error);
            return Err(match error {
                Error::Fault {
                    kind:
                        ErrorKind::MissingValue | ErrorKind::IndexOutOfBounds | ErrorKind::InvalidSchema,
                    ..
                } => ErrorKind::InvalidPlan.into(),
                _ => error,
            });
        }
        let access = self.store.edit_access();
        let bytes = access
            .bytes
            .get_mut(..required)
            .ok_or(ErrorKind::InvalidPlan)?;
        match plan {
            DetachedEdit::Strict(plan) => {
                let mut apply = blubber_core::raw::begin_apply(bytes, plan)?;
                *access.poisoned = true;
                apply.move_regions();
                encode(apply.destination())?;
                apply.finish();
                *access.poisoned = false;
                Ok(())
            }
            DetachedEdit::Subtree(plan) => {
                let write = plan.begin(bytes, access.poisoned)?;
                let mut write = write.move_regions(access.poisoned).destination();
                encode(write.bytes())?;
                write.finish(access.poisoned)
            }
            DetachedEdit::Entries(_) => Err(ErrorKind::InvalidPlan.into()),
        }
    }

    // Stop before publication if the fallible encoder fails, keeping sticky
    // poison set so partial destination writes are never framed or published.
    #[inline(always)]
    pub(crate) fn try_replace_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        self.replace_with_policy::<false, false, I>(measure, encode)
    }

    #[cfg_attr(all(target_os = "solana", not(feature = "max-depth-16")), inline)]
    #[cfg_attr(
        not(all(target_os = "solana", not(feature = "max-depth-16"))),
        inline(never)
    )]
    fn try_overwrite_exact(&mut self, span: Span, input: &[u8]) -> Result<bool> {
        if self.path_error.is_none()
            && self.selected.header(0) == 5
            && span.end.checked_sub(span.start).map(|len| len as usize) == Some(input.len())
        {
            if let Some(offset) = span.start.checked_sub(12) {
                self.with_destination::<false>(
                    offset,
                    input.len() as u32,
                    |destination, poisoned| {
                        *poisoned = true;
                        destination.copy_from_slice(input);
                        *poisoned = false;
                        Ok(())
                    },
                )?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg_attr(
        all(target_os = "solana", not(feature = "max-depth-16")),
        inline(never)
    )]
    #[cfg_attr(
        not(all(target_os = "solana", not(feature = "max-depth-16"))),
        inline(always)
    )]
    pub(crate) fn try_string(&mut self, input: &[u8]) -> Result<bool> {
        if let Offset::Exact(start) = self.fixed_offset {
            return self.try_overwrite_exact(
                Span {
                    start,
                    end: self.exact_end,
                },
                input,
            );
        }
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
        // Trying a tail loan before the general replacement pays off only for
        // the final variable field. Other fields keep the checked subtree loan.
        let variables = self.layout.header(4);
        if self.layout.header(0) != 9
            || variables == 0
            || self.layout.field_word(variables as usize - 1, true, 1) != u32::from(declaration)
        {
            return Ok(false);
        }
        self.try_string_direct(declaration, input)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_string_direct(&mut self, declaration: u16, input: &[u8]) -> Result<bool> {
        self.try_direct_write::<false>(declaration, input.len(), |bytes| {
            bytes.copy_from_slice(input)
        })
    }

    #[cfg(not(feature = "max-depth-16"))]
    #[inline(always)]
    pub(crate) fn try_string_inline(&mut self, input: &[u8]) -> Result<bool> {
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
        if self.layout.header(0) != 9
            || self.layout.header(4) != 1
            || self.layout.field_word(0, true, 1) != u32::from(declaration)
        {
            return Ok(false);
        }
        self.try_direct_write::<false>(declaration, input.len(), |bytes| {
            bytes.copy_from_slice(input)
        })
    }

    #[inline(always)]
    fn try_direct_write<const TAGGED: bool>(
        &mut self,
        declaration: u16,
        len: usize,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<bool> {
        if self.path_error.is_some() {
            return Ok(false);
        }
        self.ingress = None;
        self.fixed_offset.clear_exact();
        let access = self.store.edit_access_open()?;
        #[cfg(all(test, feature = "derive"))]
        crate::edit_routes::hit(4);
        // The caller has selected exactly this root field. Keep that geometry
        // visible to the checked writer when it is inlined on SBF.
        let path = InlinePath::root_field(declaration);
        let layout = Layout::Flat {
            checked: self.layout,
        };
        let prepared = match if TAGGED {
            blubber_core::raw::prepare_direct_write(
                access.bytes,
                self.discriminator,
                self.minimum,
                &layout,
                &path,
                len,
            )
        } else {
            blubber_core::raw::prepare_string_write(
                access.bytes,
                self.discriminator,
                self.minimum,
                &layout,
                &path,
                len,
            )
        } {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(input_extent_error(
                    error,
                    access.bytes.len(),
                    self.lazy,
                    access.poisoned,
                ))
            }
        };
        if let Some(mut write) = prepared {
            if let Some(required) = write.growth_len() {
                if required as usize > access.hard_limit {
                    return Err(ErrorKind::Capacity.into());
                }
                if required as usize > access.limit {
                    return Err(access.limit_error.into());
                }
            }
            #[cfg(feature = "pinocchio")]
            access
                .preflight
                .check(write.growth_len().unwrap_or(0) as usize)?;
            *access.poisoned = true;
            encode(write.destination());
            write.finish();
            *access.poisoned = false;
            return Ok(true);
        }
        Ok(false)
    }

    // StrMut first tries the direct string loan. Nested replacements retain
    // the immediate checked subtree loan and detached growth fallback.
    #[inline(always)]
    pub(crate) fn replace_bytes(&mut self, input: &[u8]) -> Result<()> {
        if self.lazy {
            self.replace_bytes_checked(input)
        } else {
            self.replace_bytes_strict(input)
        }
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn replace_bytes_checked(&mut self, input: &[u8]) -> Result<()> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            self.root_view()?;
            self.check_path()?;
        }
        {
            self.ingress = None;
            self.fixed_offset.clear_exact();
            let access = self.store.edit_access();
            #[cfg(feature = "pinocchio")]
            let old_used = blubber_core::read_u32(access.bytes, 8)? as usize;
            let prepared = blubber_core::raw::prepare_checked_byte_replacement(
                access.bytes,
                self.discriminator,
                self.minimum,
                self.layout,
                &self.path,
                input.len(),
                access.poisoned,
            );
            if !matches!(
                &prepared,
                Err(Error::Fault {
                    kind: ErrorKind::Capacity,
                    ..
                })
            ) {
                return prepared.and_then(|write| {
                    let required = write.required_len() as usize;
                    if required > access.hard_limit {
                        write.check_before_error(access.poisoned)?;
                        return Err(ErrorKind::Capacity.into());
                    }
                    if required > access.limit {
                        write.check_before_error(access.poisoned)?;
                        return Err(access.limit_error.into());
                    }
                    #[cfg(feature = "pinocchio")]
                    if required > old_used {
                        if let Err(error) = access.preflight.check(required) {
                            write.check_before_error(access.poisoned)?;
                            return Err(error);
                        }
                    }
                    let mut write = write.move_regions(access.poisoned).destination();
                    write.bytes().copy_from_slice(input);
                    write.finish(access.poisoned)
                });
            }
        }
        self.replace_bytes_generic(input)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn replace_bytes_strict(&mut self, input: &[u8]) -> Result<()> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            self.root_view()?;
            self.check_path()?;
        }
        {
            self.ingress = None;
            self.fixed_offset.clear_exact();
            let access = self.store.edit_access();
            match blubber_core::raw::prepare_byte_replacement(
                access.bytes,
                self.discriminator,
                self.minimum,
                self.layout,
                &self.path,
                input.len(),
            ) {
                Ok(mut write) => {
                    let required = write.required_len() as usize;
                    if required > access.hard_limit {
                        return Err(ErrorKind::Capacity.into());
                    }
                    if required > access.limit {
                        return Err(access.limit_error.into());
                    }
                    #[cfg(feature = "pinocchio")]
                    if required > write.old_used() as usize {
                        access.preflight.check(required)?;
                    }
                    *access.poisoned = true;
                    write.destination().copy_from_slice(input);
                    write.finish();
                    *access.poisoned = false;
                    return Ok(());
                }
                Err(Error::Fault {
                    kind: ErrorKind::Capacity,
                    ..
                }) => (),
                Err(error) => return Err(error),
            }
        }
        self.replace_bytes_generic(input)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn replace_bytes_generic(&mut self, input: &[u8]) -> Result<()> {
        #[cfg(all(test, feature = "derive"))]
        crate::edit_routes::hit(5);
        let mut data;
        let outcome = {
            self.ingress = None;
            self.fixed_offset.clear_exact();
            let access = self.store.edit_access();
            let resolved = blubber_core::raw::resolve_account_edit(
                access.bytes,
                self.discriminator,
                self.minimum,
                &Layout::Flat {
                    checked: self.layout,
                },
                &self.path,
            )?;
            let len = checked_u32(input.len())?;
            let span = resolved.selection().0;
            if len == span.end - span.start {
                let destination = resolved.into_destination();
                *access.poisoned = true;
                destination.copy_from_slice(input);
                *access.poisoned = false;
                return Ok(());
            }
            data = EditStage {
                input: None,
                removed: Err(ErrorKind::InvalidPlan.into()),
                encode: Some(|(), destination: &mut [u8]| {
                    destination.copy_from_slice(input);
                    Ok(())
                }),
            };
            replace_generic_different(
                self.lazy,
                resolved,
                access.poisoned,
                (access.hard_limit, access.limit, access.limit_error),
                &mut LoanStage {
                    data: &mut data,
                    #[cfg(feature = "pinocchio")]
                    preflight: access.preflight,
                },
                len,
                (),
                span,
            )
        };
        if !matches!(outcome, Ok(None)) {
            finish_growth(outcome, self.store, &mut data)?;
        }
        data.removed
    }

    #[inline(always)]
    pub(crate) fn try_fixed_map<T: Schema>(
        &mut self,
        key: &[u8],
        input: &T::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            return Ok(false);
        }
        self.ingress = None;
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
        let access = self.store.edit_access();
        let Some(mut tail) = (match blubber_core::raw::prepare_fixed_insert(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &InlinePath::root_field(declaration),
            width,
            key,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(input_extent_error(
                    error,
                    access.bytes.len(),
                    self.lazy,
                    access.poisoned,
                ))
            }
        }) else {
            return Ok(false);
        };
        let required = tail.required_len() as usize;
        if required > access.hard_limit {
            return Err(ErrorKind::Capacity.into());
        }
        if required > access.limit {
            return Err(access.limit_error.into());
        }
        #[cfg(feature = "pinocchio")]
        access.preflight.check(required)?;
        if T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        *access.poisoned = true;
        T::encode(input, tail.destination());
        tail.finish();
        *access.poisoned = false;
        Ok(true)
    }
    #[inline(always)]
    pub(crate) fn try_tail<T: Schema>(
        &mut self,
        key: Option<&[u8]>,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            return Ok(false);
        }
        self.ingress = None;
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
        let access = self.store.edit_access();
        let Some(mut tail) = (match blubber_core::raw::prepare_tail_append(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &InlinePath::root_field(declaration),
            width,
            key,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                return Err(input_extent_error(
                    error,
                    access.bytes.len(),
                    self.lazy,
                    access.poisoned,
                ))
            }
        }) else {
            return Ok(false);
        };
        let required = tail.required_len() as usize;
        if required > access.hard_limit {
            return Err(ErrorKind::Capacity.into());
        }
        if required > access.limit {
            return Err(access.limit_error.into());
        }
        #[cfg(feature = "pinocchio")]
        access.preflight.check(required)?;
        if T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        *access.poisoned = true;
        Self::encode_list_child::<T>(input, tail.destination());
        tail.finish();
        *access.poisoned = false;
        Ok(true)
    }

    // Retain direct codec calls for small audited fixed values and inputs larger than 512 bytes.
    #[inline(always)]
    fn encode_list_child<T: Schema>(input: &T::Init<'_>, destination: &mut [u8]) {
        if core::mem::size_of::<T::Init<'_>>() > 512
            || (T::__ENCODER_AUDITED && matches!(T::FIXED_SIZE, Some(width) if width <= 32))
        {
            T::encode(input, destination);
        } else {
            Self::encode_small_list_child::<T>(input, destination);
        }
    }

    // Keep primitive codec temporaries outside the edit frame on SBF.
    #[cfg_attr(target_os = "solana", inline(never))]
    fn encode_small_list_child<T: Schema>(input: &T::Init<'_>, destination: &mut [u8]) {
        T::encode(input, destination);
    }

    // A lazy clear discards every old end. The generic subtree loan retains
    // ancestor admission and publication; its input is a complete empty list.
    #[cfg_attr(target_feature = "static-syscalls", inline(always))]
    pub(crate) fn try_clear_list(&mut self) -> Option<Result<()>> {
        match self.try_empty_tail_collection::<7>() {
            Ok(true) => return Some(Ok(())),
            Err(error) => return Some(Err(error)),
            Ok(false) => {}
        }
        if !self.lazy {
            return None;
        }
        let result = self.replace_with(
            |view| {
                view.list_header()?;
                Ok((4, ()))
            },
            |(), destination| {
                blubber_core::patch_pass::write_empty_list(destination)
                    .expect("exact empty-list loan");
            },
        );
        if matches!(
            result,
            Err(Error::Fault {
                kind: ErrorKind::Truncated
                    | ErrorKind::Discriminator
                    | ErrorKind::UsedLength
                    | ErrorKind::ArithmeticOverflow
                    | ErrorKind::InvalidBoundary,
                ..
            })
        ) {
            // control: clear-poison
            self.store.set_poisoned(true);
        }
        Some(result)
    }

    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    pub(crate) fn list_edit<T: Schema, R>(
        &mut self,
        operation: ListRequest,
        input: Option<&T::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        let measure = || Ok(input.map(T::measure).transpose()?.unwrap_or(0));
        let encode = |destination: &mut [u8]| {
            if let Some(input) = input {
                Self::encode_list_child::<T>(input, destination);
            }
        };
        if T::FIXED_SIZE.is_some() {
            self.list_encoded(operation, measure, read_removed, encode)
        } else {
            self.dispatch_list_encoded(operation, measure, read_removed, encode)
        }
    }

    /// Tries a checked tail loan before the unchanged staged planner.
    #[inline(always)]
    pub(crate) fn list_tail_edit<T: Schema, R>(
        &mut self,
        operation: ListRequest,
        input: Option<&T::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        let mut read_removed = Some(read_removed);
        // Wide Removed values retain the existing staged return frame.
        if T::FIXED_SIZE.is_some() && core::mem::size_of::<R>() <= 512 {
            if let (ListRequest::Remove(index), None) = (&operation, input) {
                #[cfg(not(feature = "max-depth-16"))]
                if core::mem::size_of::<R>() <= 32 {
                    if let Some(width) = T::FIXED_SIZE.filter(|width| (1..=8).contains(width)) {
                        if let Some(result) =
                            self.try_fixed_tail_list_remove(*index, width, &mut read_removed)?
                        {
                            return Ok(result);
                        }
                        return self.reborrow().remove_planned::<T, R>(
                            *index,
                            read_removed.expect("unused removal reader"),
                        );
                    }
                }
                if let Some(result) = self.try_tail_remove(*index, None, &mut read_removed)? {
                    return Ok(result);
                }
            }
        }
        self.list_edit::<T, R>(
            operation,
            input,
            read_removed.expect("unused removal reader"),
        )
    }

    #[cfg(not(feature = "max-depth-16"))]
    #[cfg_attr(target_os = "solana", inline(never))]
    fn remove_planned<T: Schema, R>(
        &mut self,
        index: usize,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        self.list_edit::<T, R>(ListRequest::Remove(index), None, read_removed)
    }

    #[cfg(not(feature = "max-depth-16"))]
    #[inline(always)]
    fn try_fixed_tail_list_remove<R>(
        &mut self,
        index: usize,
        width: u32,
        read_removed: &mut Option<impl FnOnce(Option<View<'_>>) -> Result<R>>,
    ) -> Result<Option<R>> {
        let Some((offset, child)) = self.fixed_list_tail(width) else {
            return Ok(None);
        };
        let Some(declaration) = self.path.direct_field() else {
            return Ok(None);
        };
        if self.layout.header(0) != 9
            || self.layout.header(4) != 1
            || self.layout.header(1) != offset
            || self.layout.field_word(0, true, 1) != u32::from(declaration)
        {
            return Ok(None);
        }
        self.ingress = None;
        let access = self.store.edit_access_open()?;
        let used = blubber_core::raw::account_used(access.bytes, self.discriminator, self.minimum)
            .inspect_err(|error| {
                list_pass::poison_source_error(self.lazy, *error, access.poisoned);
            })?;
        let base = 12 + u64::from(offset);
        if base > u64::from(used) {
            return Ok(None);
        }
        let base = base as u32;
        let list = &access.bytes[base as usize..used as usize];
        let payload = blubber_core::raw::fixed_read_payload(list, width)
            .map_err(|error| View::count_error(error, 0).rebase(base))
            .inspect_err(|error| {
                list_pass::poison_source_error(self.lazy, *error, access.poisoned);
            })?;
        let count = payload.len() / width as usize;
        if index >= count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        if used as usize > access.hard_limit {
            return Err(ErrorKind::Capacity.into());
        }
        if used as usize > access.limit {
            return Err(access.limit_error.into());
        }
        let start = base + 4 + index as u32 * width;
        let end = start + width;
        let view = View::admitted_flat(&access.bytes[start as usize..end as usize], child, start);
        let result =
            read_removed.take().expect("one removal reader")(Some(view)).inspect_err(|error| {
                list_pass::poison_source_error(self.lazy, *error, access.poisoned);
            })?;
        *access.poisoned = true;
        if end != used {
            blubber_core::raw::move_bytes(
                access.bytes,
                Span {
                    start: end,
                    end: used,
                },
                start,
            )?;
        }
        let new_used = used - width;
        access.bytes[new_used as usize..used as usize].fill(0);
        blubber_core::raw::write_u32(access.bytes, base, count as u32 - 1)?;
        blubber_core::raw::write_u32(access.bytes, 8, new_used)?;
        *access.poisoned = false;
        Ok(Some(result))
    }

    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    #[cfg_attr(
        not(all(target_os = "solana", feature = "max-depth-16")),
        inline(always)
    )]
    pub(crate) fn list_encoded<R>(
        &mut self,
        operation: ListRequest,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        let child = self.collection_child()?;
        let lazy = self.lazy;
        self.execute::<true, _, _>(
            |resolved| {
                let span = resolved.selection().0;
                let count = blubber_core::read_u32(resolved.inspect_resolved(), span.start)?;
                if let ListRequest::RemoveRange(start, end) = operation {
                    if start > end || end > count {
                        return Err(ErrorKind::IndexOutOfBounds.into());
                    }
                    let _ = measure().map_err(PreparationError::input)?;
                    return if lazy && resolved.has_ancestor_run(2) {
                        prepared_input(
                            resolved.prepare_list_remove_range_ancestors(start, end, u32::MAX),
                            (),
                        )
                    } else {
                        prepared_input(resolved.prepare_list_remove_range(start, end, u32::MAX), ())
                    };
                }
                let operation = operation.checked(count)?;
                let len = measure().map_err(PreparationError::input)?;
                if lazy && resolved.has_ancestor_run(2) {
                    prepared_input(
                        resolved.prepare_list_ancestors(operation, len, u32::MAX),
                        (),
                    )
                } else {
                    prepared_input(resolved.prepare_list(operation, len, u32::MAX), ())
                }
            },
            |span, bytes, _| read_removed(removed_view(span, bytes, child)?),
            |(), destination| encode(destination),
        )
    }

    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    #[cfg_attr(
        not(all(target_os = "solana", feature = "max-depth-16")),
        inline(always)
    )]
    pub(crate) fn map_edit<V: Schema, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        input: Option<&V::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        if V::FIXED_SIZE.is_some() {
            self.map_encoded::<R>(
                operation,
                key,
                || Ok(input.map(V::measure).transpose()?.unwrap_or(0)),
                read_removed,
                |destination| {
                    if let Some(input) = input {
                        V::encode(input, destination);
                    }
                },
            )
        } else {
            self.dispatch_map_encoded::<R>(
                operation,
                key,
                || Ok(input.map(V::measure).transpose()?.unwrap_or(0)),
                read_removed,
                {
                    #[inline(always)]
                    |destination| {
                        if let Some(input) = input {
                            V::encode(input, destination);
                        }
                    }
                },
            )
        }
    }

    /// Tries a checked tail loan before the unchanged staged planner.
    pub(crate) fn map_tail_edit<V: Schema, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        input: Option<&V::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        let remove = matches!(operation, blubber_core::raw::MapEdit::Remove);
        let empty_result = matches!(operation, blubber_core::raw::MapEdit::Clear)
            || V::FIXED_SIZE.is_none()
                && remove
                && key.len() > 1
                && key.len() == self.selected.header(6) as usize;
        if empty_result && self.try_empty_tail_collection::<8>()? {
            return read_removed(None);
        }
        self.map_edit::<V, R>(operation, key, input, read_removed)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn map_remove_planned<V: Schema, R>(
        &mut self,
        key: &[u8],
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        self.map_edit::<V, R>(blubber_core::raw::MapEdit::Remove, key, None, read_removed)
    }

    #[inline(always)]
    fn try_empty_tail_collection<const TAG: u32>(&mut self) -> Result<bool> {
        let Offset::Tail(offset) = self.fixed_offset else {
            return Ok(false);
        };
        if self.path_error.is_some() || self.selected.header(0) != TAG {
            return Ok(false);
        }
        self.ingress = None;
        self.store
            .is_empty_tail(offset, self.discriminator, self.minimum)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn map_entry<V: Schema, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: blubber_core::Search,
        input: Option<&V::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        if V::FIXED_SIZE.is_some() {
            self.map_encoded_at::<R>(
                operation,
                key,
                Some(hint),
                || Ok(input.map(V::measure).transpose()?.unwrap_or(0)),
                read_removed,
                |destination| {
                    if let Some(input) = input {
                        V::encode(input, destination);
                    }
                },
            )
        } else {
            self.dispatch_map_entry_encoded::<R>(
                operation,
                key,
                hint,
                || Ok(input.map(V::measure).transpose()?.unwrap_or(0)),
                read_removed,
                {
                    #[inline(always)]
                    |destination| {
                        if let Some(input) = input {
                            V::encode(input, destination);
                        }
                    }
                },
            )
        }
    }

    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    #[cfg_attr(
        not(all(target_os = "solana", feature = "max-depth-16")),
        inline(always)
    )]
    pub(crate) fn map_encoded<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        self.map_encoded_at(operation, key, None, measure, read_removed, encode)
    }

    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    #[cfg_attr(
        all(target_os = "solana", not(feature = "max-depth-16")),
        inline(always)
    )]
    pub(crate) fn map_encoded_at<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: Option<blubber_core::Search>,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        let child = self.collection_child()?;
        let lazy = self.lazy;
        self.execute::<false, _, _>(
            |resolved| {
                let len = measure().map_err(PreparationError::input)?;
                if lazy && resolved.has_ancestor_words() {
                    return prepared_input(
                        resolved.prepare_map_ancestors(operation, key, len, u32::MAX, hint),
                        (),
                    );
                }
                match hint {
                    Some(hint) => prepared_input(
                        resolved.prepare_entry(operation, key, len, u32::MAX, hint),
                        (),
                    ),
                    None => prepared_input(resolved.prepare_map(operation, key, len, u32::MAX), ()),
                }
            },
            #[cfg_attr(target_feature = "static-syscalls", inline(always))]
            |span, bytes, _| read_removed(removed_view(span, bytes, child)?),
            |(), destination| encode(destination),
        )
    }

    pub(crate) fn list_remove_into(&mut self, index: usize, destination: &mut [u8]) -> Result<u32> {
        let child = self.collection_child()?;
        let lazy = self.lazy;
        if self.checked_list_enabled() {
            return self.execute_checked_list(
                ListRequest::Remove(index),
                || Ok(0),
                |span, bytes| {
                    extract_value(span, bytes, child, destination)?
                        .ok_or(ErrorKind::InvalidPlan.into())
                },
                |destination| assert!(destination.is_empty(), "removal has no input"),
            );
        }
        self.execute::<true, _, _>(
            |resolved| {
                let span = resolved.selection().0;
                let count = blubber_core::read_u32(resolved.inspect_resolved(), span.start)?;
                let operation = ListRequest::Remove(index).checked(count)?;
                if lazy && resolved.has_ancestor_words() {
                    prepared_input(resolved.prepare_list_ancestors(operation, 0, u32::MAX), ())
                } else {
                    prepared_input(resolved.prepare_list(operation, 0, u32::MAX), ())
                }
            },
            |span, bytes, _| {
                extract_value(span, bytes, child, destination)?.ok_or(ErrorKind::InvalidPlan.into())
            },
            |(), destination| assert!(destination.is_empty(), "removal has no input"),
        )
    }

    pub(crate) fn map_remove_into(
        &mut self,
        key: &[u8],
        destination: &mut [u8],
    ) -> Result<Option<u32>> {
        let child = self.collection_child()?;
        let lazy = self.lazy;
        if self.checked_map_enabled() {
            return self.execute_checked_map::<false, _>(
                blubber_core::raw::MapEdit::Remove,
                key,
                None,
                || Ok(0),
                |span, bytes| extract_value(span, bytes, child, destination),
                |destination| assert!(destination.is_empty(), "removal has no input"),
            );
        }
        self.execute::<false, _, _>(
            |resolved| {
                if lazy && resolved.has_ancestor_words() {
                    return prepared_input(
                        resolved.prepare_map_ancestors(
                            blubber_core::raw::MapEdit::Remove,
                            key,
                            0,
                            u32::MAX,
                            None,
                        ),
                        (),
                    );
                }
                prepared_input(
                    resolved.prepare_map(blubber_core::raw::MapEdit::Remove, key, 0, u32::MAX),
                    (),
                )
            },
            |span, bytes, _| extract_value(span, bytes, child, destination),
            |(), destination| assert!(destination.is_empty(), "removal has no input"),
        )
    }

    #[inline(always)]
    pub(crate) fn try_tail_remove<R>(
        &mut self,
        index: usize,
        key: Option<&[u8]>,
        read_removed: &mut Option<impl FnOnce(Option<View<'_>>) -> Result<R>>,
    ) -> Result<Option<R>> {
        // Avoid byte admission when cached geometry selects the staged path.
        let Offset::Tail(offset) = self.fixed_offset else {
            return Ok(None);
        };
        let selected = self.selected;
        if !matches!(selected.header(0), 7 | 8) {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if self.path_error.is_some() {
            return Ok(None);
        }
        let Some(declaration) = self.path.direct_field() else {
            return Ok(None);
        };
        self.ingress = None;
        let access = self.store.edit_access_open()?;
        if key.is_some_and(|key| {
            key.len() > 1
                && access.is_empty_tail(offset, self.discriminator, self.minimum)
                && empty_map_is_direct(&self.layout, declaration, offset, key.len())
        }) {
            return read_removed.take().expect("one removal reader")(None)
                .inspect_err(|error| {
                    list_pass::poison_source_error(self.lazy, *error, access.poisoned);
                })
                .map(Some);
        }
        let Some(removal) = blubber_core::raw::prepare_tail_remove(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &InlinePath::root_field(declaration),
            index,
            key,
        )
        .inspect_err(|error| {
            list_pass::poison_source_error(self.lazy, *error, access.poisoned);
        })?
        else {
            return Ok(None);
        };
        let required = removal.required_len() as usize;
        if required > access.hard_limit {
            return Err(ErrorKind::Capacity.into());
        }
        if required > access.limit {
            return Err(access.limit_error.into());
        }
        let span = removal.removed_span();
        let view = span.map(|span| {
            // The removal loan bounds the old region inside the logical account.
            View::admitted_flat(
                &removal.inspect()[span.start as usize..span.end as usize],
                selected.child(0, true),
                span.start,
            )
        });
        let result =
            read_removed.take().expect("one removal reader")(view).inspect_err(|error| {
                list_pass::poison_source_error(self.lazy, *error, access.poisoned);
            })?;
        if span.is_some() {
            *access.poisoned = true;
            removal.finish();
            *access.poisoned = false;
        }
        Ok(Some(result))
    }

    #[inline(always)]
    fn collection_child(&self) -> Result<Layout> {
        match self.selected.header(0) {
            7 | 8 => Ok(Layout::Flat {
                checked: self.selected.child(0, true),
            }),
            _ => Err(ErrorKind::InvalidSchema.into()),
        }
    }

    // R cannot borrow inspection bytes. I contains only input/coordinates, not
    // account references. Backend growth is the sole detached-plan boundary.
    #[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
    #[cfg_attr(
        all(target_os = "solana", not(feature = "max-depth-16")),
        inline(always)
    )]
    fn execute<'key, const LIST_FRAME: bool, I, R>(
        &mut self,
        prepare: impl for<'b> FnOnce(
            blubber_core::raw::Resolved<'b>,
        ) -> Preparation<(PreparedEdit<'b, 'key>, I)>,
        read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<R> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            self.root_view()?;
            self.check_path()?;
        }
        let mut stage = EditStage {
            input: None,
            removed: Err(ErrorKind::InvalidPlan.into()),
            encode: Some(|input, destination: &mut [u8]| {
                encode(input, destination);
                Ok(())
            }),
        };
        self.ingress = None;
        self.fixed_offset.clear_exact();
        let access = self.store.edit_access();
        let outcome = stage_bytes::<LIST_FRAME, _, _, _>(
            self.lazy,
            access,
            (self.discriminator, self.minimum),
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
            prepare,
            &mut stage,
            read_removed,
        );
        // The exact byte loan has ended: only a detached Plan can reach growth.
        if !matches!(outcome, Ok(None)) {
            finish_growth(outcome, self.store, &mut stage)?;
        }
        stage.removed
    }

    /// Returns the checked logical account length, including the envelope.
    pub fn used_len(&self) -> Result<u32> {
        self.envelope_used(self.store.read_open(false)?)
    }

    #[inline(always)]
    fn envelope_used(&self, bytes: &[u8]) -> Result<u32> {
        blubber_core::raw::account_used(bytes, self.discriminator, self.minimum)
    }

    /// Returns the checked physical length, including spare capacity.
    pub fn storage_len(&self) -> Result<u32> {
        check_state(self.store, false)?;
        checked_u32(self.store.storage_len())
    }

    /// Ensures physical room beyond the current logical account length.
    pub fn reserve(&mut self, additional: u32) -> Result<()> {
        self.require_root()?;
        let used = self.used_len()?;
        self.ingress = None;
        self.fixed_offset.clear_exact();
        self.store.reserve(used, additional as usize)
    }

    /// Attempts or schedules physical compaction to the logical account length.
    #[inline(always)]
    pub fn shrink_to_fit(&mut self) -> Result<bool> {
        if !self.root {
            return Err(self.invalid_lifecycle());
        }
        self.ingress = None;
        self.fixed_offset.clear_exact();
        self.store
            .shrink_root(crate::storage::WRITER, self.discriminator, self.minimum)
    }

    /// Completes the storage session, closing a failed root without settlement.
    #[inline(always)]
    pub fn commit(&mut self) -> Result<CommitInfo> {
        if !self.root {
            return Err(self.invalid_lifecycle());
        }
        self.store
            .commit_root(crate::storage::WRITER, self.discriminator, self.minimum)
    }

    #[cold]
    #[inline(never)]
    fn invalid_lifecycle(&self) -> Error {
        self.store
            .read_open(false)
            .and_then(|_| self.check_root_selection())
            .expect_err("child selection cannot complete a root lifecycle operation")
    }

    fn require_root(&self) -> Result<()> {
        check_state(self.store, false)?;
        self.check_root_selection()
    }

    #[inline(always)]
    fn check_root_selection(&self) -> Result<()> {
        self.check_path()?;
        if self.root {
            Ok(())
        } else {
            Err(ErrorKind::InvalidSchema.into())
        }
    }
}

#[cold]
#[inline(never)]
fn empty_map_is_direct(
    root: &CheckedLayout<'static>,
    declaration: u16,
    offset: u32,
    key_width: usize,
) -> bool {
    if root.header(0) != 9 || root.header(4) != 1 || root.header(1) != offset {
        return false;
    }
    let (field, _, map) = root.field(0, true);
    field == declaration && map.header(0) == 8 && map.header(6) as usize == key_width
}

#[inline(always)]
fn finish_fixed_list_fill<T: Schema>(
    value: &T::Init<'_>,
    walk: crate::edit_handle::FixedWalk<'_>,
    (hard, limit, limit_error): (usize, usize, ErrorKind),
    width: u32,
) -> Result<()> {
    if walk.bytes.is_empty() {
        return Ok(());
    }
    if T::measure(value)? != width {
        return Err(ErrorKind::InvalidBoundary.into());
    }
    if walk.meta.used as usize > hard {
        return Err(ErrorKind::Capacity.into());
    }
    if walk.meta.used as usize > limit {
        return Err(limit_error.into());
    }
    *walk.poisoned = true;
    crate::rewrite::encode_fixed_fill::<T, crate::List<T>>(value, walk.bytes)?;
    *walk.poisoned = false;
    Ok(())
}

#[inline(always)]
fn tail_walk<'a>(
    access: crate::storage::private::FixedAccess<'a>,
    lazy: &bool,
    discriminator: [u8; 8],
    minimum: u32,
    offset: u32,
    width: u32,
    layout: CheckedLayout<'static>,
) -> Result<crate::edit_handle::FixedWalk<'a>> {
    let physical = access.bytes.len();
    let (bytes, used, _count) = match blubber_core::raw::fixed_list_payload(
        access.bytes,
        discriminator,
        minimum,
        offset,
        width,
    ) {
        Ok(payload) => payload,
        Err(error) => {
            let lazy = *lazy;
            let error = match error {
                Error::Fault {
                    kind: ErrorKind::ArithmeticOverflow,
                    offset: Error::NO_OFFSET,
                } if lazy => Error::new(ErrorKind::ArithmeticOverflow, 12 + offset),
                other => other,
            };
            list_pass::poison_source_error(lazy, error, access.poisoned);
            return Err(error);
        }
    };
    // Successful kernel admission proves the complete physical length fits u32
    // and used == 16 + offset + bytes.len().
    let storage_len = physical as u32;
    Ok(crate::edit_handle::FixedWalk {
        bytes,
        poisoned: access.poisoned,
        meta: crate::edit_handle::FixedMeta {
            lazy: crate::edit_handle::WalkPolicy::new(*lazy),
            layout,
            used,
            storage_len,
            end: used as usize,
        },
    })
}

#[inline(never)]
fn validate_load<S: RootSchema>(store: &mut dyn Resize, discriminator: [u8; 8]) -> Result<()> {
    View::load::<S>(store.read_admission(true)?, discriminator)?;
    store.set_poisoned(false);
    Ok(())
}

#[inline(always)]
fn check_state(store: &dyn Resize, allow_poison: bool) -> Result<()> {
    if store.is_closed() {
        Err(ErrorKind::Closed.into())
    } else if store.is_poisoned() && !allow_poison {
        Err(ErrorKind::Poisoned.into())
    } else {
        Ok(())
    }
}

// These direct gateways report source header failures with a wire offset.
// With a representable source, offset-free overflow names the requested extent.
#[cold]
fn input_extent_error(error: Error, physical: usize, lazy: bool, poisoned: &mut bool) -> Error {
    if matches!(
        error,
        Error::Fault {
            kind: ErrorKind::ArithmeticOverflow,
            offset: Error::NO_OFFSET,
        }
    ) && physical <= u32::MAX as usize
    {
        return error;
    }
    list_pass::poison_source_error(lazy, error, poisoned);
    error
}

// Generic checked ingress keeps its pre-write frame; lazy fixed entries use a fallible ancestor publication.
// Preparation distinguishes caller measurement failures from source planning.
// Only error variants carry this distinction; admitted plans keep their ABI.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PreparationError {
    InputFault { kind: ErrorKind, offset: u32 },
    SourceFault { kind: ErrorKind, offset: u32 },
    Program { code: u64 },
}
pub(crate) type Preparation<T> = core::result::Result<T, PreparationError>;
// Origin must fit the old error ABI; admitted plans retain their checked frame.
const _: () = assert!(core::mem::size_of::<PreparationError>() == core::mem::size_of::<Error>());
impl From<Error> for PreparationError {
    #[inline(always)]
    fn from(error: Error) -> Self {
        if matches!(error, Error::Fault { offset, .. } if offset != Error::NO_OFFSET) {
            Self::source(error)
        } else {
            Self::input(error)
        }
    }
}
impl From<ErrorKind> for PreparationError {
    fn from(kind: ErrorKind) -> Self {
        Self::input(kind.into())
    }
}
impl PreparationError {
    #[inline(always)]
    pub(crate) fn input(error: Error) -> Self {
        match error {
            Error::Fault { kind, offset } => Self::InputFault { kind, offset },
            Error::Program { code } => Self::Program { code },
            _ => Self::InputFault {
                kind: ErrorKind::InvalidPlan,
                offset: Error::NO_OFFSET,
            },
        }
    }
    #[inline(always)]
    pub(crate) fn source(error: Error) -> Self {
        match error {
            Error::Fault { kind, offset } => Self::SourceFault { kind, offset },
            Error::Program { code } => Self::Program { code },
            _ => Self::SourceFault {
                kind: ErrorKind::InvalidPlan,
                offset: Error::NO_OFFSET,
            },
        }
    }
    #[inline(always)]
    pub(crate) fn into_error(self) -> Error {
        match self {
            Self::InputFault { kind, offset } | Self::SourceFault { kind, offset } => {
                Error::Fault { kind, offset }
            }
            Self::Program { code } => Error::Program { code },
        }
    }
    #[cold]
    pub(crate) fn report(self, lazy: bool, poisoned: &mut bool) -> Error {
        if let Self::SourceFault { kind, offset } = self {
            let error = Error::Fault { kind, offset };
            if lazy {
                let _ = list_pass::source::<()>(Err(error), poisoned);
            }
            error
        } else {
            self.into_error()
        }
    }
}

enum PreparedEdit<'a, 'key> {
    Strict(blubber_core::raw::Prepared<'a, 'key>),
    Ancestors(blubber_core::raw::AncestorPrepared<'a, 'key>),
}
impl<'a, 'key> From<blubber_core::raw::Prepared<'a, 'key>> for PreparedEdit<'a, 'key> {
    #[inline(always)]
    fn from(p: blubber_core::raw::Prepared<'a, 'key>) -> Self {
        Self::Strict(p)
    }
}
impl<'a, 'key> From<blubber_core::raw::AncestorPrepared<'a, 'key>> for PreparedEdit<'a, 'key> {
    #[inline(always)]
    fn from(p: blubber_core::raw::AncestorPrepared<'a, 'key>) -> Self {
        Self::Ancestors(p)
    }
}
impl<'key> PreparedEdit<'_, 'key> {
    fn check_before_error(&self, poisoned: &mut bool) -> Result<()> {
        match self {
            Self::Strict(_) => Ok(()),
            Self::Ancestors(p) => p.check_before_error(poisoned),
        }
    }
    #[inline(always)]
    fn prepared_len(&self) -> u32 {
        match self {
            Self::Strict(p) => p.prepared_len(),
            Self::Ancestors(p) => p.prepared_len(),
        }
    }
    #[inline(always)]
    fn inspect_prepared(&self) -> &[u8] {
        match self {
            Self::Strict(p) => p.inspect_prepared(),
            Self::Ancestors(p) => p.inspect_prepared(),
        }
    }
    #[inline(always)]
    fn inspect_removed(&self) -> Option<Span> {
        match self {
            Self::Strict(p) => p.inspect_removed(),
            Self::Ancestors(p) => p.inspect_removed(),
        }
    }
    #[inline(always)]
    fn is_missing_fixed_remove(&self) -> bool {
        match self {
            Self::Strict(p) => p.is_missing_fixed_remove(),
            Self::Ancestors(p) => p.is_missing_fixed_remove(),
        }
    }
    #[inline(always)]
    fn detach(self) -> DetachedEdit<'key> {
        match self {
            Self::Strict(p) => DetachedEdit::Strict(p.detach()),
            Self::Ancestors(p) => DetachedEdit::Entries(p.detach()),
        }
    }
}

// Detached requests retain the existing strict gateway or fresh header replanning.
enum DetachedEdit<'key> {
    Strict(Plan<'key>),
    Subtree(blubber_core::raw::CheckedSubtreePlan),
    Entries(blubber_core::raw::AncestorPlan<'key>),
}

impl DetachedEdit<'_> {
    fn required_storage_len(&self) -> u32 {
        match self {
            Self::Strict(plan) => plan.required_storage_len(),
            Self::Subtree(plan) => plan.required_storage_len(),
            Self::Entries(plan) => plan.required_storage_len(),
        }
    }
}

#[cfg_attr(target_os = "solana", inline(never))]
fn apply_detached(
    plan: DetachedEdit<'_>,
    store: &mut dyn Resize,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    match plan {
        DetachedEdit::Strict(plan) => grow_and_apply(plan, store, required, encode),
        DetachedEdit::Entries(plan) => apply_detached_entries(plan, store, required, encode),
        DetachedEdit::Subtree(plan) => apply_detached_subtree(plan, store, required, encode),
    }
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
fn apply_detached_entries(
    plan: blubber_core::raw::AncestorPlan<'_>,
    store: &mut dyn Resize,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    if let Err(error) = store.resize(required) {
        let access = store.edit_access();
        plan.check_detached_error(access.bytes, access.poisoned)?;
        return Err(error);
    }
    store.set_poisoned(true);
    let access = store.edit_access();
    let apply = plan.begin(&mut access.bytes[..required], access.poisoned)?;
    let mut apply = apply.move_regions(access.poisoned).destination();
    encode(apply.bytes())?;
    apply.finish(access.poisoned)
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
fn apply_detached_subtree(
    plan: blubber_core::raw::CheckedSubtreePlan,
    store: &mut dyn Resize,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    if let Err(error) = store.resize(required) {
        let access = store.edit_access();
        plan.check_detached_error(access.bytes, access.poisoned)?;
        return Err(error);
    }
    store.set_poisoned(true);
    let access = store.edit_access();
    let write = plan.begin(&mut access.bytes[..required], access.poisoned)?;
    let mut write = write.move_regions(access.poisoned).destination();
    encode(write.bytes())?;
    write.finish(access.poisoned)
}

// Growth runs after detaching the exact byte loan. Keep its Plan and the
// readiness Result<Apply> out of the frame retaining wide Removed values.
#[cfg_attr(target_os = "solana", inline(never))]
fn grow_and_apply(
    plan: Plan<'_>,
    store: &mut dyn Resize,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    store.resize(required)?;
    store.set_poisoned(true);
    let result = begin_unwrapped(store, plan, required, encode);
    let mut poisoned = true;
    let result = blubber_core::patch_pass::finish_publication(&mut poisoned, result);
    store.set_poisoned(poisoned);
    result
}

#[cfg_attr(target_os = "solana", inline(never))]
fn begin_unwrapped(
    store: &mut dyn Resize,
    plan: Plan<'_>,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    complete_apply(
        blubber_core::raw::begin_apply(&mut store.bytes_mut()[..required], plan),
        encode,
    )
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn complete_apply(
    apply: Result<blubber_core::raw::Apply<'_, '_>>,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    let mut apply = apply?;
    apply.move_regions();
    encode(apply.destination())?;
    apply.finish();
    Ok(())
}

#[inline(always)]
fn removed_view(span: Option<Span>, bytes: &[u8], layout: Layout) -> Result<Option<View<'_>>> {
    span.map(|span| {
        View::inherited(
            &bytes[span.start as usize..span.end as usize],
            layout,
            span.start,
        )
    })
    .transpose()
}

fn extract_value(
    span: Option<Span>,
    bytes: &[u8],
    layout: Layout,
    destination: &mut [u8],
) -> Result<Option<u32>> {
    let Some(view) = removed_view(span, bytes, layout)? else {
        return Ok(None);
    };
    view.validate()?;
    let source = view.bytes();
    if destination.len() < source.len() {
        return Err(ErrorKind::Capacity.into());
    }
    destination[..source.len()].copy_from_slice(source);
    Ok(Some(source.len() as u32))
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn complete_prepared(
    prepared: PreparedEdit<'_, '_>,
    poisoned: &mut bool,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    match prepared {
        PreparedEdit::Strict(p) => complete_apply(p.begin_prepared(), encode),
        PreparedEdit::Ancestors(p) => complete_ancestors(p, poisoned, encode),
    }
}

// Keep the new ancestor state machine out of ordinary fixed-entry frames.
#[cfg_attr(target_os = "solana", inline(never))]
fn complete_ancestors(
    prepared: blubber_core::raw::AncestorPrepared<'_, '_>,
    poisoned: &mut bool,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    let apply = prepared.begin_prepared()?;
    let mut apply = apply.move_regions(poisoned).destination();
    encode(apply.bytes())?;
    apply.finish(poisoned)
}

/// Full-width typed requests, narrowed only after the single path resolution.
#[derive(Clone, Copy)]
pub(crate) enum ListRequest {
    Push,
    Insert(usize),
    Replace(usize),
    Remove(usize),
    RemoveRange(u32, u32),
    Truncate(usize),
    Pop,
    Clear,
}

impl ListRequest {
    fn checked(self, count: u32) -> Result<ListEdit> {
        use crate::list_bounds::{checked_list_index, truncate_len};
        Ok(match self {
            Self::Push => ListEdit::Insert(count),
            Self::Insert(index) => ListEdit::Insert(checked_list_index(index, count, true)?),
            Self::Replace(index) => ListEdit::Replace(checked_list_index(index, count, false)?),
            Self::Remove(index) => ListEdit::Remove(checked_list_index(index, count, false)?),
            Self::RemoveRange(_, _) => return Err(ErrorKind::InvalidBoundary.into()),
            Self::Truncate(len) => ListEdit::Truncate(truncate_len(len, count)),
            Self::Pop => ListEdit::Pop,
            Self::Clear => ListEdit::Clear,
        })
    }
}

// Keep Resolved/Result<Resolved> out of the frame retaining Prepared and Removed.
#[cfg_attr(target_os = "solana", inline(never))]
#[cfg_attr(not(target_os = "solana"), inline(always))]
fn prepare_bytes<'a, 'key, I>(
    bytes: &'a mut [u8],
    discriminator: [u8; 8],
    minimum: u32,
    layout: &Layout,
    path: &InlinePath,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
) -> Preparation<(PreparedEdit<'a, 'key>, I)> {
    prepare_bytes_body(bytes, discriminator, minimum, layout, path, prepare)
}

#[inline(always)]
fn prepare_bytes_body<'a, 'key, I>(
    bytes: &'a mut [u8],
    discriminator: [u8; 8],
    minimum: u32,
    layout: &Layout,
    path: &InlinePath,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
) -> Preparation<(PreparedEdit<'a, 'key>, I)> {
    prepare_resolved(
        blubber_core::raw::resolve_account_edit(bytes, discriminator, minimum, layout, path),
        prepare,
    )
}

// Large removed values keep preparation out of their SBF frame.
#[cfg_attr(target_os = "solana", inline(never))]
fn prepare_bytes_large<'a, 'key, I>(
    bytes: &'a mut [u8],
    discriminator: [u8; 8],
    minimum: u32,
    layout: &Layout,
    path: &InlinePath,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
) -> Preparation<(PreparedEdit<'a, 'key>, I)> {
    prepare_bytes(bytes, discriminator, minimum, layout, path, prepare)
}

// Keep preparation and the outgoing Plan away from a wide Removed slot.
#[cfg_attr(target_os = "solana", inline(never))]
#[allow(clippy::too_many_arguments)] // Exclusive loan, size policy and staged encoder.
fn stage_bytes<'a, 'key, const LIST_FRAME: bool, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    access: crate::storage::private::EditAccess<'a>,
    (discriminator, minimum): ([u8; 8], u32),
    layout: &Layout,
    path: &InlinePath,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
    stage: &mut EditStage<I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    // Unit map results share preparation; lists and wider results retain its frame.
    let prepared = match (
        blubber_core::MAX_DEPTH,
        core::mem::size_of::<R>(),
        LIST_FRAME,
    ) {
        (8, 0, false) => {
            prepare_bytes_body(access.bytes, discriminator, minimum, layout, path, prepare)
        }
        _ => {
            if core::mem::size_of::<R>() > 512 && !cfg!(feature = "max-depth-16") {
                prepare_bytes_large(access.bytes, discriminator, minimum, layout, path, prepare)
            } else {
                prepare_bytes(access.bytes, discriminator, minimum, layout, path, prepare)
            }
        }
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return Err(error.report(lazy, access.poisoned)),
    };
    stage_selected::<LIST_FRAME, _, _, _>(
        lazy,
        prepared,
        access.poisoned,
        (access.hard_limit, access.limit, access.limit_error),
        &mut LoanStage {
            data: stage,
            #[cfg(feature = "pinocchio")]
            preflight: access.preflight,
        },
        read_removed,
    )
}

#[cfg_attr(target_os = "solana", inline(never))]
fn stage_replacement<const SOURCE: bool, I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: Result<blubber_core::raw::Resolved<'_>>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
) -> Result<Option<DetachedEdit<'static>>> {
    if let (true, Err(error)) = (lazy, &resolved) {
        list_pass::source::<()>(Err(*error), poisoned)?;
    }
    let resolved = resolved?;
    replace_selected::<SOURCE, _, _>(lazy, resolved, poisoned, limits, stage, measure)
}

#[cfg_attr(target_os = "solana", inline(never))]
fn replace_selected<const SOURCE: bool, I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
) -> Result<Option<DetachedEdit<'static>>> {
    let (span, layout) = resolved.selection();
    let bytes = &resolved.inspect_resolved()[span.start as usize..span.end as usize];
    let view = View::inherited_for_edit(bytes, layout, span.start)?;
    let (len, input) = match measure(view) {
        Ok(pair) => pair,
        Err(error) => {
            if SOURCE {
                return Err(PreparationError::from(error).report(lazy, poisoned));
            }
            return Err(error);
        }
    };
    if len == span.end - span.start {
        let data = &mut *stage.data;
        let destination = resolved.into_destination();
        *poisoned = true;
        data.encode.take().expect("one replacement encoder")(input, destination)?;
        *poisoned = false;
        data.removed = Ok(());
        return Ok(None);
    }
    replace_different(lazy, resolved, poisoned, limits, stage, len, input, span)
}

// Keep growth planning and its larger frame away from equal-size overwrites.
#[cfg_attr(target_os = "solana", inline(never))]
#[allow(clippy::too_many_arguments)] // Exclusive loan, size policy and staged encoder.
fn replace_different<I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    len: u32,
    input: I,
    _span: Span,
) -> Result<Option<DetachedEdit<'static>>> {
    if lazy && resolved.has_ancestor_words() && resolved.subtree_fits(len) {
        let write = resolved.prepare_subtree_checked(len, poisoned)?;
        let required = write.required_len() as usize;
        if required > limits.0 {
            write.check_before_error(poisoned)?;
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            write.check_before_error(poisoned)?;
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            if let Err(error) = stage.preflight.check(required) {
                write.check_before_error(poisoned)?;
                return Err(error);
            }
        }
        let mut write = write.move_regions(poisoned).destination();
        stage.data.encode.take().expect("one replacement encoder")(input, write.bytes())?;
        write.finish(poisoned)?;
        stage.data.removed = Ok(());
        return Ok(None);
    }
    if resolved.subtree_fits(len) {
        let mut write = resolved.prepare_subtree(len)?;
        let required = write.required_len() as usize;
        if required > limits.0 {
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            stage.preflight.check(required)?;
        }
        *poisoned = true;
        stage.data.encode.take().expect("one replacement encoder")(input, write.destination())?;
        write.finish();
        *poisoned = false;
        stage.data.removed = Ok(());
        return Ok(None);
    }
    if lazy && resolved.has_ancestor_words() {
        let required = resolved.subtree_required(len)? as usize;
        if required > limits.0 {
            resolved.check_ancestor_error(len, poisoned)?;
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            resolved.check_ancestor_error(len, poisoned)?;
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            if let Err(error) = stage.preflight.check(required) {
                resolved.check_ancestor_error(len, poisoned)?;
                return Err(error);
            }
        }
        let plan = resolved.defer_subtree(len)?;
        stage.data.input = Some(input);
        stage.data.removed = Ok(());
        return Ok(Some(DetachedEdit::Subtree(plan)));
    }
    if core::mem::size_of::<I>() > 0 {
        let prepared = prepare_replacement(resolved, len, input);
        stage_prepared::<false, _, _, _>(lazy, prepared, poisoned, limits, stage, |_, _, _| Ok(()))
    } else {
        replace_different_fallback(lazy, resolved, poisoned, limits, stage, len, input)
    }
}

#[cfg_attr(target_os = "solana", inline(never))]
fn replace_different_fallback<I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    len: u32,
    input: I,
) -> Result<Option<DetachedEdit<'static>>> {
    let prepared = prepare_replacement(resolved, len, input);
    stage_prepared::<false, _, _, _>(lazy, prepared, poisoned, limits, stage, |_, _, _| Ok(()))
}

// Keep byte staging separate at depth sixteen. This mirrors the callback body
// so its original default-depth ABI and small-edit CU controls stay intact.
#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
#[allow(clippy::too_many_arguments)] // Exclusive loan, size policy and staged encoder.
fn replace_generic_different<I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    len: u32,
    input: I,
    _span: Span,
) -> Result<Option<DetachedEdit<'static>>> {
    if lazy && resolved.has_ancestor_words() && resolved.subtree_fits(len) {
        let write = resolved.prepare_subtree_checked(len, poisoned)?;
        let required = write.required_len() as usize;
        if required > limits.0 {
            write.check_before_error(poisoned)?;
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            write.check_before_error(poisoned)?;
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            if let Err(error) = stage.preflight.check(required) {
                write.check_before_error(poisoned)?;
                return Err(error);
            }
        }
        let mut write = write.move_regions(poisoned).destination();
        stage.data.encode.take().expect("one replacement encoder")(input, write.bytes())?;
        write.finish(poisoned)?;
        stage.data.removed = Ok(());
        return Ok(None);
    }
    if resolved.subtree_fits(len) {
        let mut write = resolved.prepare_subtree(len)?;
        let required = write.required_len() as usize;
        if required > limits.0 {
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            stage.preflight.check(required)?;
        }
        *poisoned = true;
        stage.data.encode.take().expect("one replacement encoder")(input, write.destination())?;
        write.finish();
        *poisoned = false;
        stage.data.removed = Ok(());
        return Ok(None);
    }
    if lazy && resolved.has_ancestor_words() {
        let required = resolved.subtree_required(len)? as usize;
        if required > limits.0 {
            resolved.check_ancestor_error(len, poisoned)?;
            return Err(ErrorKind::Capacity.into());
        }
        if required > limits.1 {
            resolved.check_ancestor_error(len, poisoned)?;
            return Err(limits.2.into());
        }
        #[cfg(feature = "pinocchio")]
        if len > _span.end - _span.start {
            if let Err(error) = stage.preflight.check(required) {
                resolved.check_ancestor_error(len, poisoned)?;
                return Err(error);
            }
        }
        let plan = resolved.defer_subtree(len)?;
        stage.data.input = Some(input);
        stage.data.removed = Ok(());
        return Ok(Some(DetachedEdit::Subtree(plan)));
    }
    replace_different_fallback(lazy, resolved, poisoned, limits, stage, len, input)
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn prepare_replacement<I>(
    resolved: blubber_core::raw::Resolved<'_>,
    len: u32,
    input: I,
) -> Result<(PreparedEdit<'_, 'static>, I)> {
    prepared_input(resolved.prepare_replace(len, u32::MAX), input)
}

// Output slots keep wide Removed values out of each preparation/apply frame.
struct EditStage<I, R, E> {
    input: Option<I>,
    removed: Result<R>,
    encode: Option<E>,
}

// This short loan ends before detached growth reborrows the backend. Keep the
// context behind the existing stage argument, including equal-size overwrites.
struct LoanStage<'s, I, R, E> {
    data: &'s mut EditStage<I, R, E>,
    #[cfg(feature = "pinocchio")]
    preflight: crate::storage::private::Preflight<'s>,
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn stage_prepared<'key, const LIST_FRAME: bool, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    result: Result<(PreparedEdit<'_, 'key>, I)>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    stage_selected::<LIST_FRAME, _, _, _>(lazy, result?, poisoned, limits, stage, read_removed)
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
fn stage_selected<'key, const LIST_FRAME: bool, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    (prepared, input): (PreparedEdit<'_, 'key>, I),
    poisoned: &mut bool,
    (hard_limit, limit, limit_error): (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    match (
        blubber_core::MAX_DEPTH,
        core::mem::size_of::<R>(),
        LIST_FRAME,
    ) {
        (8, 0..=8, true) => match prepared {
            PreparedEdit::Strict(prepared) => stage_plain_list_unit(
                lazy,
                (prepared, input),
                poisoned,
                (hard_limit, limit, limit_error),
                stage,
                read_removed,
            ),
            PreparedEdit::Ancestors(prepared) => {
                let mut slot = Some((PreparedEdit::Ancestors(prepared), input));
                let mut ctx = StageContext {
                    lazy,
                    poisoned,
                    limits: (hard_limit, limit, limit_error),
                };
                stage_selected_outlined(&mut ctx, &mut slot, stage, read_removed)
            }
        },
        (8, _, _) => {
            let mut slot = Some((prepared, input));
            let mut ctx = StageContext {
                lazy,
                poisoned,
                limits: (hard_limit, limit, limit_error),
            };
            stage_selected_outlined(&mut ctx, &mut slot, stage, read_removed)
        }
        _ => stage_selected_body(
            lazy,
            (prepared, input),
            poisoned,
            (hard_limit, limit, limit_error),
            stage,
            read_removed,
        ),
    }
}

// Keep the original small-list plan direct through publication.
#[inline(always)]
fn stage_plain_list_unit<'key, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    (prepared, input): (blubber_core::raw::Prepared<'_, 'key>, I),
    poisoned: &mut bool,
    (hard_limit, limit, limit_error): (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    let required = prepared.prepared_len() as usize;
    if required > hard_limit {
        return Err(ErrorKind::Capacity.into());
    }
    if required > limit {
        return Err(limit_error.into());
    }
    #[cfg(feature = "pinocchio")]
    if required > blubber_core::read_u32(prepared.inspect_prepared(), 8)? as usize {
        stage.preflight.check(required)?;
    }
    let stage = &mut *stage.data;
    stage.removed = read_removed(
        prepared.inspect_removed(),
        prepared.inspect_prepared(),
        &input,
    );
    list_pass::source_try!(
        lazy,
        stage.removed.as_ref().map(|_| ()).map_err(|error| *error),
        poisoned,
    );
    if prepared.is_missing_fixed_remove() {
        return Ok(None);
    }
    if required <= prepared.inspect_prepared().len() {
        *poisoned = true;
        let encode = stage.encode.take().expect("one prepared encoder");
        complete_apply(prepared.begin_prepared(), |destination| {
            encode(input, destination)
        })?;
        *poisoned = false;
        Ok(None)
    } else {
        stage.input = Some(input);
        Ok(Some(DetachedEdit::Strict(prepared.detach())))
    }
}

struct StageContext<'a> {
    lazy: bool,
    poisoned: &'a mut bool,
    limits: (usize, usize, ErrorKind),
}

// Keep checked publication separate from its preparation frame.
#[cfg_attr(target_os = "solana", inline(never))]
fn stage_selected_outlined<'key, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    ctx: &mut StageContext<'_>,
    prepared: &mut Option<(PreparedEdit<'_, 'key>, I)>,
    stage: &mut LoanStage<'_, I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    let prepared = prepared.take().expect("one prepared edit");
    stage_selected_body(
        ctx.lazy,
        prepared,
        ctx.poisoned,
        ctx.limits,
        stage,
        read_removed,
    )
}

#[inline(always)]
fn stage_selected_body<'key, I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    (prepared, input): (PreparedEdit<'_, 'key>, I),
    poisoned: &mut bool,
    (hard_limit, limit, limit_error): (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, R, E>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<Option<DetachedEdit<'key>>> {
    let required = prepared.prepared_len() as usize;
    if required > hard_limit {
        prepared.check_before_error(poisoned)?;
        return Err(ErrorKind::Capacity.into());
    }
    if required > limit {
        prepared.check_before_error(poisoned)?;
        return Err(limit_error.into());
    }
    #[cfg(feature = "pinocchio")]
    if required > blubber_core::read_u32(prepared.inspect_prepared(), 8)? as usize {
        if let Err(error) = stage.preflight.check(required) {
            prepared.check_before_error(poisoned)?;
            return Err(error);
        }
    }
    let stage = &mut *stage.data;
    let removed = if cfg!(target_feature = "static-syscalls") && core::mem::size_of::<R>() <= 32 {
        decode_removed_in_place(&prepared, &input, &mut stage.removed, read_removed)
    } else {
        decode_removed(&prepared, &input, &mut stage.removed, read_removed)
    };
    if removed.is_err() {
        prepared.check_before_error(poisoned)?;
        if lazy {
            list_pass::source(removed, poisoned)?;
        } else {
            removed?;
        }
    }
    if prepared.is_missing_fixed_remove() {
        return Ok(None);
    }
    if required <= prepared.inspect_prepared().len() {
        *poisoned = true;
        let encode = stage.encode.take().expect("one prepared encoder");
        complete_prepared(prepared, poisoned, |destination| encode(input, destination))?;
        *poisoned = false;
        Ok(None)
    } else {
        stage.input = Some(input);
        Ok(Some(prepared.detach()))
    }
}

#[cfg_attr(target_os = "solana", inline(never))]
fn finish_growth<I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    result: Result<Option<DetachedEdit<'_>>>,
    store: &mut dyn Resize,
    stage: &mut EditStage<I, R, E>,
) -> Result<()> {
    if let Some(plan) = result? {
        let required = plan.required_storage_len() as usize;
        let input = stage.input.take().expect("detached input");
        let encode = stage.encode.take().expect("one detached encoder");
        apply_detached(plan, store, required, |destination| {
            encode(input, destination)
        })?;
    }
    Ok(())
}

// Separate the resolver's Result, unwrapped loan and caller's preparation frame.
#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn prepare_resolved<'a, 'key, I>(
    result: Result<blubber_core::raw::Resolved<'a>>,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
) -> Preparation<(PreparedEdit<'a, 'key>, I)> {
    prepare_selected(result.map_err(PreparationError::source)?, prepare)
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn prepare_selected<'a, 'key, I>(
    resolved: blubber_core::raw::Resolved<'a>,
    prepare: impl FnOnce(blubber_core::raw::Resolved<'a>) -> Preparation<(PreparedEdit<'a, 'key>, I)>,
) -> Preparation<(PreparedEdit<'a, 'key>, I)> {
    prepare(resolved)
}

#[cfg_attr(target_os = "solana", inline(never))]
fn decode_removed<I, R>(
    prepared: &PreparedEdit<'_, '_>,
    input: &I,
    result: &mut Result<R>,
    read: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
    decode_removed_in_place(prepared, input, result, read)
}

#[inline(always)]
fn decode_removed_in_place<I, R>(
    prepared: &PreparedEdit<'_, '_>,
    input: &I,
    result: &mut Result<R>,
    read: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
    *result = read(
        prepared.inspect_removed(),
        prepared.inspect_prepared(),
        input,
    );
    result.as_ref().map(|_| ()).map_err(|error| *error)
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    all(target_os = "solana", not(feature = "max-depth-16")),
    inline(always)
)]
fn prepared_input<'a, 'key, I, P: Into<PreparedEdit<'a, 'key>>, F: From<Error>>(
    result: Result<P>,
    input: I,
) -> core::result::Result<(PreparedEdit<'a, 'key>, I), F> {
    Ok((result.map_err(F::from)?.into(), input))
}

#[cfg(all(test, feature = "derive", feature = "alloc", feature = "pinocchio"))]
#[path = "edit/tests.rs"]
mod funding_tests;

#[cfg(test)]
#[path = "edit/unit/tests.rs"]
mod tests;

#[cfg(all(test, feature = "derive"))]
mod map_ingress_controls {
    use super::*;
    crate::__root_schema!(__Map, crate::Map<u8,u8>);

    #[test]
    fn malformed_encoding_invalidates_owned_and_parent_ingress() {
        for reborrow in [false, true] {
            let mut bytes = [0; 40];
            {
                let mut store = crate::SliceStore::new(&mut bytes);
                AccountEdit::initialize::<__Map>(&mut store, *b"affineQ6", &[(1, 3), (2, 4)])
                    .unwrap()
                    .commit()
                    .unwrap();
            }
            let mut store = crate::SliceStore::new(&mut bytes);
            let mut root = AccountEdit::load::<__Map>(&mut store, *b"affineQ6").unwrap();
            let encode = |_: (), destination: &mut [u8]| {
                destination.copy_from_slice(&[2, 0, 0, 0, 1, 3, 1, 4])
            };
            if reborrow {
                root.reborrow()
                    .replace_with(|_| Ok((8, ())), encode)
                    .unwrap();
            } else {
                root.replace_with(|_| Ok((8, ())), encode).unwrap();
            }
            // A handwritten encoder can violate its functional contract; a
            // later cursor must scan those changed keys rather than reuse ingress.
            assert!(
                matches!(root.fixed_map::<u8>(1), Err(error) if error == Error::new(ErrorKind::DuplicateKey,18))
            );
        }
    }
}
