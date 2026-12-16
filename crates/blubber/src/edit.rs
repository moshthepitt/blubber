//! Exclusive account roots with checked lifecycle and short read borrows.

use crate::storage::Backend as WriteStorage;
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
pub(crate) struct AccountEdit<'a> {
    path_error: Option<ErrorKind>,
    // Pack root/ingress flags and OffsetKind into one byte alongside lazy: bool
    // so AccountEdit fits in 184 bytes with free niches for Mode/Entry/Result.
    // Authenticated history never supplies a full-validation certificate.
    lazy: bool,
    flags: u8,
    offset_value: u32,
    minimum: u32,
    discriminator: [u8; 8],
    exact_end: u32,
    store: &'a mut dyn WriteStorage,
    layout: CheckedLayout<'static>,
    selected: CheckedLayout<'static>,
    path: InlinePath,
}

const OFFSET_MASK: u8 = 0b0011;
const FLAG_ROOT: u8 = 0b0100;
// Affine evidence: only full validation sets this bit. Reborrowing moves it
// into the child and clears the parent. Every mutable storage access clears
// it, so no retained parent can certify bytes changed by a child.
const FLAG_INGRESS: u8 = 0b1000;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum OffsetKind {
    Fixed = 0,
    Tail = 1,
    Exact = 2,
    Unknown = 3,
}

impl OffsetKind {
    #[inline(always)]
    const fn from_flags(flags: u8) -> Self {
        match flags & OFFSET_MASK {
            0 => Self::Fixed,
            1 => Self::Tail,
            2 => Self::Exact,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy)]
enum Offset {
    Fixed(u32),
    Tail(u32),
    Exact(u32),
    Unknown,
}
impl Offset {
    #[inline(always)]
    const fn from_parts(kind: OffsetKind, value: u32) -> Self {
        match kind {
            OffsetKind::Fixed => Self::Fixed(value),
            OffsetKind::Tail => Self::Tail(value),
            OffsetKind::Exact => Self::Exact(value),
            OffsetKind::Unknown => Self::Unknown,
        }
    }
    #[inline(always)]
    const fn into_parts(self) -> (OffsetKind, u32) {
        match self {
            Self::Fixed(x) => (OffsetKind::Fixed, x),
            Self::Tail(x) => (OffsetKind::Tail, x),
            Self::Exact(x) => (OffsetKind::Exact, x),
            Self::Unknown => (OffsetKind::Unknown, 0),
        }
    }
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

pub(crate) type FixedTailPop<K, R> = Option<Option<(K, R)>>;

type FixedTailListOpen<'a> = (
    crate::storage::private::EditAccess<'a>,
    CheckedLayout<'static>,
    u32,
    u32,
    usize,
);

type FixedTailMapOpen<'a> = (
    crate::storage::private::EditAccess<'a>,
    CheckedLayout<'static>,
    u32,
    u32,
    usize,
    usize,
);

impl<'a> AccountEdit<'a> {
    #[inline(always)]
    fn fixed_offset(&self) -> Offset {
        Offset::from_parts(OffsetKind::from_flags(self.flags), self.offset_value)
    }

    #[inline(always)]
    fn set_fixed_offset(&mut self, offset: Offset) {
        let (kind, value) = offset.into_parts();
        self.flags = (self.flags & !OFFSET_MASK) | (kind as u8);
        self.offset_value = value;
    }

    #[inline(always)]
    fn clear_exact(&mut self) {
        if (self.flags & OFFSET_MASK) == OffsetKind::Exact as u8 {
            self.flags = (self.flags & !OFFSET_MASK) | (OffsetKind::Unknown as u8);
            self.offset_value = 0;
        }
    }

    #[inline(always)]
    fn take_offset_for_reborrow(&mut self) -> (OffsetKind, u32) {
        let kind = OffsetKind::from_flags(self.flags);
        let value = self.offset_value;
        if kind == OffsetKind::Exact {
            self.flags = (self.flags & !OFFSET_MASK) | (OffsetKind::Unknown as u8);
            self.offset_value = 0;
        }
        (kind, value)
    }

    #[inline(always)]
    fn is_root(&self) -> bool {
        self.flags & FLAG_ROOT != 0
    }

    #[inline(always)]
    fn clear_root(&mut self) {
        self.flags &= !FLAG_ROOT;
    }

    #[inline(always)]
    fn has_ingress(&self) -> bool {
        self.flags & FLAG_INGRESS != 0
    }

    #[inline(always)]
    fn set_ingress(&mut self) {
        self.flags |= FLAG_INGRESS;
    }

    #[inline(always)]
    fn clear_ingress(&mut self) {
        self.flags &= !FLAG_INGRESS;
    }

    #[inline(always)]
    fn take_ingress(&mut self) -> bool {
        let had = self.has_ingress();
        self.clear_ingress();
        had
    }

    #[inline(always)]
    pub(crate) fn is_tail(&self) -> bool {
        (self.flags & OFFSET_MASK) == OffsetKind::Tail as u8
    }

    pub(crate) fn is_lazy(&self) -> bool {
        self.lazy
    }

    #[inline(always)]
    pub(crate) fn check_open(&self) -> Result<()> {
        check_state(self.store, false)
    }

    pub(crate) fn grow_to(&mut self, required: usize) -> Result<()> {
        self.store.check_resize(required)?;
        if required > self.store.storage_len() {
            self.store.resize(required)?;
            if self.store.storage_len() < required {
                return Err(ErrorKind::InvalidPlan.into());
            }
        }
        Ok(())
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
        store: &'a mut dyn WriteStorage,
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
            edit.set_ingress();
            Ok(edit)
        }
    }

    /// Fully validates an account, clearing poison only after validation passes.
    ///
    /// This is the recovery path after an interrupted host encoding. Invalid
    /// bytes leave the poison flag set; a closed session cannot be reopened.
    #[doc(hidden)]
    #[inline(always)]
    pub fn load<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
    ) -> Result<Self> {
        validate_load::<S>(store, discriminator)?;
        let mut edit = Self::new::<S>(store, discriminator, false);
        edit.set_ingress();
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
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
        init: S::Init<'_>,
    ) -> Result<Self> {
        check_state(store, false)?;
        let root_len = S::measure(&init)?;
        Self::initialize_encoding::<S>(store, discriminator, InitSource { init }, root_len)
    }

    pub(crate) fn initialize_measured<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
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
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
        source: InitSource<'_, S>,
        root_len: u32,
    ) -> Result<Self> {
        let used = crate::schema::checked_add(12, root_len)?;
        if discriminator == [0; 8] {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if root_len < S::MIN_SIZE {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        checked_u32(store.storage_len())?;
        let head = store.bytes();
        let prefix_len = head.len().min(8);
        if head[..prefix_len] != [0; 8][..prefix_len] {
            return Err(Error::new(ErrorKind::AlreadyInitialized, 0));
        }
        store.check_initialize_resize(used as usize)?;
        if used as usize > store.storage_len() {
            store.resize(used as usize)?;
        }
        if store.bytes().len() < used as usize {
            return Err(ErrorKind::InvalidPlan.into());
        }
        store.set_poisoned(true);
        let bytes = store.bytes_mut();
        bytes[used as usize..].fill(0);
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
            edit.set_ingress();
        }
        Ok(edit)
    }

    #[inline(always)]
    fn new<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
        lazy: bool,
    ) -> Self {
        #[cfg(feature = "pinocchio")]
        store.admit_envelope(crate::storage::WRITER);
        Self {
            store,
            layout: S::__layout(),
            minimum: S::MIN_SIZE,
            discriminator,
            selected: S::__layout(),
            path: EMPTY_PATH,
            path_error: None,
            flags: FLAG_ROOT
                | if S::FIXED_SIZE.is_some() {
                    OffsetKind::Fixed as u8
                } else {
                    OffsetKind::Tail as u8
                },
            lazy,
            offset_value: 0,
            exact_end: 0,
        }
    }

    pub(crate) fn verify_root(&self) -> Result<()> {
        if !self.is_root() {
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
        if self.is_root() {
            return Ok(root);
        }
        if let Offset::Tail(offset) = self.fixed_offset() {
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
        if let Some(offset) = self.fixed_offset().fixed() {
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
        if let Offset::Tail(offset) = self.fixed_offset() {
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
        let flags = self.flags;
        self.clear_ingress();
        let (offset_kind, offset_value) = self.take_offset_for_reborrow();
        AccountEdit {
            store: &mut *self.store,
            layout: self.layout,
            minimum: self.minimum,
            discriminator: self.discriminator,
            selected: self.selected,
            path: self.path,
            path_error: self.path_error,
            flags: (flags & !OFFSET_MASK) | (offset_kind as u8),
            lazy: self.lazy,
            offset_value,
            exact_end: self.exact_end,
        }
    }

    #[inline(always)]
    pub(crate) fn set_exact_span(&mut self, span: Span) {
        if self.path_error.is_none() && self.selected.header(0) == 5 {
            self.set_fixed_offset(Offset::Exact(span.start));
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
            if let (Some(base), Some((index, offset))) = (self.fixed_offset().base(), fixed) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.clear_root();
                    self.set_fixed_offset(Offset::Fixed(absolute));
                    self.selected = self.selected.child(index as usize, false);
                    return;
                }
            }
        }
        self.clear_root();
        self.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            if let Some((index, offset)) = fixed {
                self.set_fixed_offset(self.fixed_offset().field(self.selected, Some(offset)));
                self.selected = self.selected.child(index as usize, false);
            } else {
                self.set_fixed_offset(self.fixed_offset().field(self.selected, None));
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
            if let (Some(base), Some(offset)) = (self.fixed_offset().base(), offset) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.clear_root();
                    self.set_fixed_offset(Offset::Fixed(absolute));
                    self.selected = selected;
                    return;
                }
            }
        }
        self.clear_root();
        self.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            self.set_fixed_offset(self.fixed_offset().field(self.selected, offset));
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
            if let (Some(base), Some(offset)) = (self.fixed_offset().base(), offset) {
                if let Some(absolute) = base.checked_add(offset) {
                    self.clear_root();
                    self.set_fixed_offset(Offset::Fixed(absolute));
                    self.selected = selected;
                    return;
                }
            }
        }
        self.clear_root();
        self.clear_exact();
        if self.path.push(Step::Field(declaration)).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            let next_offset = match (self.fixed_offset(), offset, tail_prefix) {
                (Offset::Tail(base), None, Some(prefix)) => base
                    .checked_add(prefix)
                    .map_or(Offset::Unknown, Offset::Tail),
                _ => Offset::Unknown,
            };
            self.set_fixed_offset(next_offset);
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
        if self.is_root() {
            let child_flags = self.flags & FLAG_INGRESS;
            self.clear_ingress();
            let (offset_kind, offset_value) = match self.fixed_offset() {
                Offset::Tail(0) => (OffsetKind::Tail, prefix),
                _ => (OffsetKind::Unknown, 0),
            };
            return AccountEdit {
                path_error: None,
                lazy: self.lazy,
                store: &mut *self.store,
                layout: self.layout,
                minimum: self.minimum,
                discriminator: self.discriminator,
                selected,
                path: InlinePath::root_field(declaration),
                flags: child_flags | (offset_kind as u8),
                offset_value,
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
        self.clear_ingress();
        self.clear_exact();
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
        self.clear_root();
        self.clear_exact();
        if self.path.push(step).is_err() {
            self.path_error = Some(ErrorKind::DepthExceeded);
        }
        if self.path_error.is_none() {
            let parent = self.selected;
            let next_offset = match (parent.header(0), step) {
                (9, Step::Field(id)) => {
                    parent
                        .declaration_index(id)
                        .map_or(Offset::Unknown, |wire| {
                            let fixed = (wire < parent.header(3) as usize)
                                .then(|| parent.field(wire, false).1);
                            self.fixed_offset().field(parent, fixed)
                        })
                }
                _ => Offset::Unknown,
            };
            self.set_fixed_offset(next_offset);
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
        self.clear_root();
        self.set_fixed_offset(Offset::Unknown);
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

    #[inline(always)]
    pub(crate) fn can_fixed_child(&self, span: Span, expected: u32) -> bool {
        check_state(self.store, false).is_ok()
            && self.check_path().is_ok()
            && self.selected.child(0, true).is_fixed()
            && span.end.checked_sub(span.start) == Some(expected)
            && span.start >= 12
            && self.store.read_open(false).is_ok_and(|bytes| {
                u32::try_from(bytes.len()).is_ok()
                    && blubber_core::raw::account_used(bytes, self.discriminator, self.minimum)
                        .is_ok_and(|used| span.end <= used)
            })
    }

    pub(crate) fn exact_region(
        mut self,
        base: u32,
        width: u32,
        child: CheckedLayout<'static>,
    ) -> Result<crate::edit_handle::Region<'a>> {
        let offset = base.checked_sub(12).ok_or(ErrorKind::InvalidBoundary)?;
        self.clear_ingress();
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
            poisoned: core::cell::Cell::from_mut(access.poisoned),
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
        if expected == 0 {
            return None;
        }
        let Offset::Tail(offset) = self.fixed_offset() else {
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
        if expected == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if let Some((offset, child)) = self.fixed_list_tail(expected) {
            self.clear_ingress();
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
        if expected == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if let Offset::Tail(offset) = self.fixed_offset() {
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
        self.clear_ingress();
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
        if !self.has_ingress() {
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
        if expected == 0 || K::SIZE == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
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
        self.clear_ingress();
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
    pub(crate) fn borrow_fixed_bytes(&self, expected: u32) -> Result<&[u8]> {
        let view = self.view()?;
        if view.bytes().len() != expected as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        Ok(view.bytes())
    }

    #[inline(always)]
    pub(crate) fn borrow_fixed_bytes_mut(&mut self, expected: u32) -> Result<&mut [u8]> {
        if let Some(offset) = self.fixed_offset().fixed() {
            if self.path_error.is_none() {
                if self.selected.header(1) != expected {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                let root_width = self.layout.is_fixed().then(|| self.layout.header(1));
                let access = self.store.fixed_access()?;
                self.flags &= !FLAG_INGRESS;
                return Ok(list_pass::source_try!(
                    self.lazy,
                    blubber_core::raw::fixed_destination(
                        access.bytes,
                        self.discriminator,
                        self.minimum,
                        root_width,
                        offset,
                        expected,
                    ),
                    access.poisoned
                ));
            }
        }
        let view = source_result!(self, self.view());
        if view.bytes().len() != expected as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let start = view.base() as usize;
        let end = start + expected as usize;
        self.clear_ingress();
        let access = self.store.fixed_access()?;
        if end > access.bytes.len() {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        Ok(&mut access.bytes[start..end])
    }

    #[inline(always)]
    pub(crate) fn borrow_str_mut(&mut self) -> Result<&mut str> {
        let view = source_result!(self, self.view());
        let start = view.base() as usize;
        let end = start + view.bytes().len();
        self.clear_ingress();
        let access = self.store.fixed_access()?;
        if end > access.bytes.len() {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let lazy = self.lazy;
        let slice = &mut access.bytes[start..end];
        core::str::from_utf8_mut(slice).map_err(|error| {
            let err =
                Error::new(ErrorKind::InvalidUtf8, error.valid_up_to() as u32).rebase(start as u32);
            list_pass::poison_source_error(lazy, err, access.poisoned);
            err
        })
    }

    #[inline(always)]
    pub(crate) fn set_fixed<T: crate::Fixed>(&mut self, value: &T) -> Option<Result<()>> {
        if self.path_error.is_some() {
            return None;
        }
        let offset = self.fixed_offset().fixed()?;
        Some(self.overwrite_fixed(offset, value))
    }

    #[inline(always)]
    fn overwrite_fixed<T: crate::Fixed>(&mut self, offset: u32, value: &T) -> Result<()> {
        self.with_fixed_destination(offset, T::SIZE, |destination, poisoned| {
            if T::__ENCODER_AUDITED {
                (*value).encode_into(destination);
            } else {
                *poisoned = true;
                (*value).encode_into(destination);
                *poisoned = false;
            }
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
        self.flags &= !FLAG_INGRESS;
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
        if let (Some(width), Some(offset)) = (S::FIXED_SIZE, self.fixed_offset().fixed()) {
            return self.with_fixed_destination(offset, width, |bytes, poisoned| {
                crate::edit_handle::write_fixed_tagged::<S>(
                    bytes,
                    core::cell::Cell::from_mut(poisoned),
                    value,
                )
            });
        }

        // A root field can use the direct loan for an equal-size write or a tail change.
        if let Some(declaration) = self.path.direct_field() {
            let view = source_result!(self, self.view());
            if (self.flags & OFFSET_MASK) == OffsetKind::Tail as u8 {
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
        let width = T::FIXED_SIZE
            .filter(|&w| w > 0)
            .ok_or(ErrorKind::InvalidSchema)?;
        if let Some((offset, child)) = self.fixed_list_tail(width) {
            self.clear_ingress();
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
        let admitted = self.take_ingress();
        self.clear_exact();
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
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            source_result!(self, self.root_view());
            self.check_path()?;
        }
        let mut stage = EditStage {
            input: None,
            removed: Err(ErrorKind::InvalidPlan.into()),
            encode: Some(encode),
        };
        self.clear_ingress();
        self.clear_exact();
        let access = self.store.edit_access_open()?;
        let mut detached = None;
        stage_replacement::<SOURCE, _, _>(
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
            &mut detached,
            measure,
        )?;
        if detached.is_some() {
            if TAGGED {
                let plan = detached.take().expect("one detached tagged plan");
                let input = stage.input.take().ok_or(ErrorKind::InvalidPlan)?;
                let encode = stage.encode.take().ok_or(ErrorKind::InvalidPlan)?;
                self.grow_tagged(plan, |bytes| encode(input, bytes))?;
            } else {
                finish_growth(&mut detached, self.store, &mut stage)?;
            }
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
            if !self.store.is_closed() {
                if let DetachedEdit::Subtree(plan) = &plan {
                    let access = self.store.edit_access();
                    plan.check_detached_error(access.bytes, access.poisoned)?;
                }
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
        if let Offset::Exact(start) = self.fixed_offset() {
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
        self.clear_ingress();
        self.clear_exact();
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
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            self.root_view()?;
            self.check_path()?;
        }
        {
            self.clear_ingress();
            self.clear_exact();
            let access = self.store.edit_access_open()?;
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
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            self.root_view()?;
            self.check_path()?;
        }
        {
            self.clear_ingress();
            self.clear_exact();
            let access = self.store.edit_access_open()?;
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
        let mut detached = None;
        {
            self.clear_ingress();
            self.clear_exact();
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
                &mut detached,
                len,
                (),
                span,
            )?;
        }
        if detached.is_some() {
            finish_growth(&mut detached, self.store, &mut data)?;
        }
        data.removed
    }

    #[inline]
    fn fixed_tail_collection_open(
        &mut self,
        offset: u32,
        child: CheckedLayout<'static>,
        stride: u32,
    ) -> Result<Option<FixedTailListOpen<'_>>> {
        if stride == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let Some(declaration) = self.path.direct_field() else {
            return Ok(None);
        };
        if self.layout.header(0) != 9
            || self.layout.header(4) != 1
            || self.layout.header(1) != offset
        {
            return Ok(None);
        }
        let (actual_decl, _, actual) = self.layout.field(0, true);
        if actual_decl != declaration
            || actual.header(0) != self.selected.header(0)
            || (actual.header(0) == 8 && actual.header(6) != self.selected.header(6))
        {
            return Ok(None);
        }
        let actual_child = actual.child(0, true);
        if !actual_child.is_fixed() || actual_child.header(1) != child.header(1) {
            return Ok(None);
        }
        self.clear_ingress();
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
        let collection = &access.bytes[base as usize..used as usize];
        let _payload = blubber_core::raw::fixed_read_payload(collection, stride)
            .map_err(|error| View::count_error(error, 0).rebase(base))
            .inspect_err(|error| {
                list_pass::poison_source_error(self.lazy, *error, access.poisoned);
            })?;
        let count = blubber_core::read_u32(collection, 0)? as usize;
        Ok(Some((access, child, base, used, count)))
    }

    #[inline(always)]
    fn fixed_tail_list_open(&mut self, width: u32) -> Result<Option<FixedTailListOpen<'_>>> {
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let Some((offset, child)) = self.fixed_list_tail(width) else {
            return Ok(None);
        };
        self.fixed_tail_collection_open(offset, child, width)
    }

    #[inline(always)]
    fn fixed_map_tail(
        &self,
        key_width: u32,
        val_width: u32,
    ) -> Option<(u32, CheckedLayout<'static>)> {
        if key_width == 0 || val_width == 0 {
            return None;
        }
        let Offset::Tail(offset) = self.fixed_offset() else {
            return None;
        };
        if self.path_error.is_some()
            || self.selected.header(0) != 8
            || self.selected.header(6) != key_width
        {
            return None;
        }
        let child = self.selected.child(0, true);
        (child.is_fixed() && child.header(1) == val_width).then_some((offset, child))
    }

    #[inline(always)]
    fn fixed_tail_map_open(
        &mut self,
        key_width: u32,
        val_width: u32,
    ) -> Result<Option<FixedTailMapOpen<'_>>> {
        if key_width == 0 || val_width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        let Some((offset, child)) = self.fixed_map_tail(key_width, val_width) else {
            return Ok(None);
        };
        let Some(stride) = key_width.checked_add(val_width) else {
            return Ok(None);
        };
        let Some((access, child, base, used, count)) =
            self.fixed_tail_collection_open(offset, child, stride)?
        else {
            return Ok(None);
        };
        Ok(Some((access, child, base, used, count, stride as usize)))
    }

    #[inline(always)]
    fn publish_fixed_tail(
        access: crate::storage::private::EditAccess<'_>,
        base: u32,
        new_count: u32,
        new_used: u32,
    ) -> Result<()> {
        blubber_core::raw::write_u32(access.bytes, base, new_count)?;
        blubber_core::raw::write_u32(access.bytes, 8, new_used)?;
        *access.poisoned = false;
        Ok(())
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_list_push<T: Schema>(
        &mut self,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        let Some(new_count) = (count as u32).checked_add(1) else {
            return Err(ErrorKind::ArithmeticOverflow.into());
        };
        let new_used = crate::schema::checked_add(used, width)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        access.preflight.check(new_used as usize)?;
        if new_used as usize > access.bytes.len() {
            return Ok(false);
        }
        if !T::__MEASURE_REUSABLE && T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        *access.poisoned = true;
        Self::encode_list_child::<T>(input, &mut access.bytes[used as usize..new_used as usize]);
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_list_bulk_insert<T: Schema>(
        &mut self,
        index: Option<usize>,
        values: &[T::Init<'_>],
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        let at = index.unwrap_or(count);
        if at > count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let add_count = blubber_core::checked_u32(values.len())?;
        let new_count = crate::schema::checked_add(count as u32, add_count)?;
        let add_bytes = crate::schema::mul(add_count, width)?;
        let new_used = crate::schema::checked_add(used, add_bytes)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        if add_bytes > 0 {
            access.preflight.check(new_used as usize)?;
        }
        if new_used as usize > access.bytes.len() {
            return Ok(false);
        }
        if !T::__MEASURE_REUSABLE {
            for value in values {
                if T::measure(value)? != width {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
            }
        }
        if values.is_empty() {
            return Ok(true);
        }
        let width_usize = width as usize;
        let start = base as usize + 4 + at * width_usize;
        let dest_end = start + add_bytes as usize;
        *access.poisoned = true;
        if start < used as usize {
            access.bytes.copy_within(start..used as usize, dest_end);
        }
        if T::__ENCODER_AUDITED {
            for (slot, value) in access.bytes[start..dest_end]
                .chunks_exact_mut(width_usize)
                .zip(values)
            {
                T::encode(value, slot);
            }
        } else {
            for (slot, value) in access.bytes[start..dest_end]
                .chunks_exact_mut(width_usize)
                .zip(values)
            {
                if T::encode_slot(value, slot)? != width_usize {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
            }
        }
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_upsert<K: crate::MapKey, V: Schema>(
        &mut self,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<Option<Option<V::Removed>>> {
        if core::mem::size_of::<V::Removed>() > 32 {
            return Ok(None);
        }
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        let unrestricted =
            const { crate::codecs::is_unrestricted_key::<K>() && V::__ENCODER_AUDITED };
        let was_ingress = self.has_ingress();
        let lazy = self.lazy;
        if !unrestricted || key.len() != K::SIZE as usize || (!lazy && !was_ingress) {
            return Ok(None);
        }
        let Some((access, child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        let key_len = K::SIZE as usize;
        let entries_start = base as usize + 4;
        let mut lo = 0usize;
        let mut found: Option<usize> = None;
        if count > 0 {
            let last_pos = entries_start.wrapping_add((count - 1).wrapping_mul(stride));
            match crate::readers::compare_keys_fast(
                &access.bytes[last_pos..last_pos.wrapping_add(key_len)],
                key,
            ) {
                core::cmp::Ordering::Less => {
                    if !was_ingress && count >= 2 {
                        let prev_pos = last_pos.wrapping_sub(stride);
                        Self::check_key_pair_order(
                            access.bytes,
                            prev_pos,
                            last_pos,
                            key_len,
                            lazy,
                            access.poisoned,
                        )?;
                        if count >= 3 {
                            let mid_pos =
                                entries_start.wrapping_add((count >> 1).wrapping_mul(stride));
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start,
                                mid_pos,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                            Self::check_key_pair_order(
                                access.bytes,
                                mid_pos,
                                last_pos,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                    }
                    lo = count;
                }
                core::cmp::Ordering::Equal => {
                    if !was_ingress && count >= 2 {
                        Self::check_key_pair_order(
                            access.bytes,
                            last_pos.wrapping_sub(stride),
                            last_pos,
                            key_len,
                            lazy,
                            access.poisoned,
                        )?;
                        if count >= 3 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start,
                                last_pos,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                    }
                    found = Some(count - 1);
                }
                core::cmp::Ordering::Greater => {
                    if count == 1 {
                        lo = 0;
                    } else {
                        if !was_ingress {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start,
                                last_pos,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        match crate::readers::compare_keys_fast(
                            &access.bytes[entries_start..entries_start.wrapping_add(key_len)],
                            key,
                        ) {
                            core::cmp::Ordering::Greater => {
                                if !was_ingress {
                                    Self::check_key_pair_order(
                                        access.bytes,
                                        entries_start,
                                        entries_start.wrapping_add(stride),
                                        key_len,
                                        lazy,
                                        access.poisoned,
                                    )?;
                                }
                                lo = 0;
                            }
                            core::cmp::Ordering::Equal => {
                                if !was_ingress {
                                    Self::check_key_pair_order(
                                        access.bytes,
                                        entries_start,
                                        entries_start.wrapping_add(stride),
                                        key_len,
                                        lazy,
                                        access.poisoned,
                                    )?;
                                }
                                found = Some(0);
                            }
                            core::cmp::Ordering::Less => {
                                let (pos, hit) = Self::search_fixed_tail_range::<K>(
                                    access.bytes,
                                    entries_start,
                                    count - 1,
                                    stride,
                                    1,
                                    Some(last_pos),
                                    key,
                                    lazy,
                                    access.poisoned,
                                )?;
                                if hit {
                                    if !was_ingress {
                                        let hit_pos =
                                            entries_start.wrapping_add(pos.wrapping_mul(stride));
                                        Self::check_key_pair_order(
                                            access.bytes,
                                            hit_pos.wrapping_sub(stride),
                                            hit_pos,
                                            key_len,
                                            lazy,
                                            access.poisoned,
                                        )?;
                                        Self::check_key_pair_order(
                                            access.bytes,
                                            hit_pos,
                                            hit_pos.wrapping_add(stride),
                                            key_len,
                                            lazy,
                                            access.poisoned,
                                        )?;
                                    }
                                    found = Some(pos);
                                } else {
                                    lo = pos;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(idx) = found {
            access.check_limits(used as usize)?;
            if !V::__MEASURE_REUSABLE && V::measure(input)? != width {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            let val_start = entries_start
                .wrapping_add(idx.wrapping_mul(stride))
                .wrapping_add(key_len);
            let val_end = val_start.wrapping_add(width as usize);
            let view =
                View::admitted_flat(&access.bytes[val_start..val_end], child, val_start as u32);
            let removed = V::read_removed(view).inspect_err(|error| {
                list_pass::poison_source_error(lazy, *error, access.poisoned);
            })?;
            V::encode(input, &mut access.bytes[val_start..val_end]);
            return Ok(Some(Some(removed)));
        }
        let new_count = crate::schema::checked_add(count as u32, 1)?;
        let new_used = crate::schema::checked_add(used, stride as u32)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        access.preflight.check(new_used as usize)?;
        if new_used as usize > access.bytes.len() {
            return Ok(None);
        }
        if !V::__MEASURE_REUSABLE && V::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let pos = entries_start.wrapping_add(lo.wrapping_mul(stride));
        *access.poisoned = true;
        if pos < used as usize {
            access
                .bytes
                .copy_within(pos..used as usize, pos.wrapping_add(stride));
        }
        access.bytes[pos..pos.wrapping_add(key_len)].copy_from_slice(key);
        V::encode(
            input,
            &mut access.bytes[pos.wrapping_add(key_len)..pos.wrapping_add(stride)],
        );
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(Some(None))
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_clear<K: crate::MapKey, V: Schema>(&mut self) -> Result<bool> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(false);
        };
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count, _stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(false);
        };
        access.check_limits(used as usize)?;
        if count == 0 {
            return Ok(true);
        }
        let new_used = base + 4;
        *access.poisoned = true;
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, 0, new_used)?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_fill<K: crate::MapKey, V: Schema>(
        &mut self,
        value: &V::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(false);
        };
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(false);
        };
        access.check_limits(used as usize)?;
        if count == 0 {
            return Ok(true);
        }
        if !V::__MEASURE_REUSABLE && V::measure(value)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let key_len = K::SIZE as usize;
        *access.poisoned = true;
        if V::__ENCODER_AUDITED {
            for entry in access.bytes[base as usize + 4..used as usize].chunks_exact_mut(stride) {
                V::encode(value, &mut entry[key_len..]);
            }
        } else {
            for entry in access.bytes[base as usize + 4..used as usize].chunks_exact_mut(stride) {
                if V::encode_slot(value, &mut entry[key_len..])? != width as usize {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
            }
        }
        *access.poisoned = false;
        Ok(true)
    }

    /// Hint-verified O(1) replace for `OccupiedEntry::insert` on a fixed tail map.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_entry_replace<K: crate::MapKey, V: Schema>(
        &mut self,
        index: u32,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<Option<V::Removed>> {
        if core::mem::size_of::<V::Removed>() > 32 {
            return Ok(None);
        }
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        if key.len() != K::SIZE as usize || (!self.lazy && !self.has_ingress()) {
            return Ok(None);
        }
        let lazy = self.lazy;
        let Some((access, child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        let idx = index as usize;
        if idx >= count {
            return Ok(None);
        }
        let entry_start = base as usize + 4 + idx * stride;
        let key_len = K::SIZE as usize;
        if &access.bytes[entry_start..entry_start + key_len] != key {
            return Ok(None);
        }
        access.check_limits(used as usize)?;
        if !V::__MEASURE_REUSABLE && V::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let val_start = entry_start + key_len;
        let val_view = View::admitted_flat(
            &access.bytes[val_start..val_start + width as usize],
            child,
            val_start as u32,
        );
        let removed = V::read_removed(val_view).inspect_err(|error| {
            list_pass::poison_source_error(lazy, *error, access.poisoned);
        })?;
        *access.poisoned = true;
        V::encode(
            input,
            &mut access.bytes[val_start..val_start + width as usize],
        );
        *access.poisoned = false;
        Ok(Some(removed))
    }

    /// Hint-verified O(1)-bracketed insert for `VacantEntry::insert` on a fixed tail map.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_entry_insert<K: crate::MapKey, V: Schema>(
        &mut self,
        index: u32,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(false);
        };
        let unrestricted =
            const { crate::codecs::is_unrestricted_key::<K>() && V::__ENCODER_AUDITED };
        let was_ingress = self.has_ingress();
        let lazy = self.lazy;
        if !unrestricted || key.len() != K::SIZE as usize || (!lazy && !was_ingress) {
            return Ok(false);
        }
        let Some((access, _child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(false);
        };
        let idx = index as usize;
        if idx > count {
            return Ok(false);
        }
        let entries_start = base as usize + 4;
        let key_len = K::SIZE as usize;
        if idx > 0 {
            let prev = entries_start + (idx - 1) * stride;
            if crate::readers::compare_keys_fast(&access.bytes[prev..prev + key_len], key)
                != core::cmp::Ordering::Less
            {
                return Ok(false);
            }
            if !was_ingress && idx >= 2 {
                Self::check_key_pair_order(
                    access.bytes,
                    prev - stride,
                    prev,
                    key_len,
                    lazy,
                    access.poisoned,
                )?;
                if idx == count && count >= 3 {
                    let mid = entries_start + (count >> 1) * stride;
                    Self::check_key_pair_order(
                        access.bytes,
                        entries_start,
                        mid,
                        key_len,
                        lazy,
                        access.poisoned,
                    )?;
                    Self::check_key_pair_order(
                        access.bytes,
                        mid,
                        prev,
                        key_len,
                        lazy,
                        access.poisoned,
                    )?;
                }
            }
        }
        if idx < count {
            let next = entries_start + idx * stride;
            if crate::readers::compare_keys_fast(key, &access.bytes[next..next + key_len])
                != core::cmp::Ordering::Less
            {
                return Ok(false);
            }
            if !was_ingress && idx + 1 < count {
                Self::check_key_pair_order(
                    access.bytes,
                    next,
                    next + stride,
                    key_len,
                    lazy,
                    access.poisoned,
                )?;
            }
        }
        let new_count = crate::schema::checked_add(count as u32, 1)?;
        let new_used = crate::schema::checked_add(used, stride as u32)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        access.preflight.check(new_used as usize)?;
        if new_used as usize > access.bytes.len() {
            return Ok(false);
        }
        if !V::__MEASURE_REUSABLE && V::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let insert_at = entries_start + idx * stride;
        *access.poisoned = true;
        if idx < count {
            access
                .bytes
                .copy_within(insert_at..used as usize, insert_at + stride);
        }
        access.bytes[insert_at..insert_at + key_len].copy_from_slice(key);
        V::encode(
            input,
            &mut access.bytes[insert_at + key_len..insert_at + stride],
        );
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(true)
    }

    #[inline(always)]
    fn check_key_pair_order(
        bytes: &[u8],
        prev_pos: usize,
        curr_pos: usize,
        key_len: usize,
        lazy: bool,
        poisoned: &mut bool,
    ) -> Result<()> {
        match crate::readers::compare_keys_fast(
            &bytes[prev_pos..prev_pos + key_len],
            &bytes[curr_pos..curr_pos + key_len],
        ) {
            core::cmp::Ordering::Less => Ok(()),
            core::cmp::Ordering::Equal => {
                let err = Error::new(ErrorKind::DuplicateKey, curr_pos as u32);
                list_pass::poison_source_error(lazy, err, poisoned);
                Err(err)
            }
            core::cmp::Ordering::Greater => {
                let err = Error::new(ErrorKind::UnsortedKeys, curr_pos as u32);
                list_pass::poison_source_error(lazy, err, poisoned);
                Err(err)
            }
        }
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_pop_boundary<K: crate::MapKey, V: Schema>(
        &mut self,
        last: bool,
    ) -> Result<FixedTailPop<K, V::Removed>> {
        if core::mem::size_of::<(K, V::Removed)>() > 64 {
            return Ok(None);
        }
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let lazy = self.lazy;
        let Some((access, child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        access.check_limits(used as usize)?;
        if count == 0 {
            return Ok(Some(None));
        }
        let entries_start = base as usize + 4;
        let key_len = K::SIZE as usize;
        let idx = if last { count - 1 } else { 0 };
        let pos = entries_start.wrapping_add(idx.wrapping_mul(stride));
        let key = K::decode_key(&access.bytes[pos..pos.wrapping_add(key_len)])
            .map_err(|error| error.rebase(pos as u32))
            .inspect_err(|error| {
                list_pass::poison_source_error(lazy, *error, access.poisoned);
            })?;
        let val_start = pos.wrapping_add(key_len);
        let val_end = pos.wrapping_add(stride);
        let view = View::admitted_flat(&access.bytes[val_start..val_end], child, val_start as u32);
        let removed = V::read_removed(view).inspect_err(|error| {
            list_pass::poison_source_error(lazy, *error, access.poisoned);
        })?;
        let new_used = used - stride as u32;
        *access.poisoned = true;
        if !last && count > 1 {
            access
                .bytes
                .copy_within(entries_start + stride..used as usize, entries_start);
        }
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, (count - 1) as u32, new_used)?;
        Ok(Some(Some((key, removed))))
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_list_swap_remove<T: Schema>(
        &mut self,
        index: usize,
    ) -> Result<Option<T::Removed>> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(None);
        };
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let lazy = self.lazy;
        let Some((access, child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(None);
        };
        if index >= count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        access.check_limits(used as usize)?;
        let width_usize = width as usize;
        let start = base as usize + 4 + index * width_usize;
        let end = start + width_usize;
        let view = View::admitted_flat(&access.bytes[start..end], child, start as u32);
        let removed = T::read_removed(view).inspect_err(|error| {
            list_pass::poison_source_error(lazy, *error, access.poisoned);
        })?;
        let last_start = used as usize - width_usize;
        *access.poisoned = true;
        if start != last_start {
            access.bytes.copy_within(last_start..used as usize, start);
        }
        access.bytes[last_start..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, (count - 1) as u32, last_start as u32)?;
        Ok(Some(removed))
    }

    /// Atomic O(1) swap-remove for any fixed-width list (fast tail path + atomic
    /// non-tail fallback that validates all ancestor directory words and limits
    /// before mutating storage).
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn swap_remove_fixed_list<T: Schema>(&mut self, index: usize) -> Result<T::Removed> {
        let width = T::FIXED_SIZE
            .filter(|&w| w > 0)
            .ok_or(ErrorKind::InvalidSchema)?;
        if let Some(removed) = self.try_fixed_tail_list_swap_remove::<T>(index)? {
            return Ok(removed);
        }
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            self.root_view()?;
            self.check_path()?;
        }
        let child = self.collection_child()?;
        let lazy = self.lazy;
        self.clear_ingress();
        self.clear_exact();
        let access = self.store.edit_access_open()?;
        let (hard_limit, limit, limit_error) =
            (access.hard_limit, access.limit, access.limit_error);
        let resolved = blubber_core::raw::resolve_account_edit(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
        )
        .inspect_err(|error| {
            list_pass::poison_source_error(lazy, *error, access.poisoned);
        })?;
        let span = resolved.selection().0;
        let list_bytes = &resolved.inspect_resolved()[span.start as usize..span.end as usize];
        let payload = blubber_core::raw::fixed_read_payload(list_bytes, width)
            .map_err(|error| View::count_error(error, 0).rebase(span.start))
            .inspect_err(|error| {
                list_pass::poison_source_error(lazy, *error, access.poisoned);
            })?;
        let count = (payload.len() / width as usize) as u32;
        if index >= count as usize {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let prepared = resolved
            .prepare_list(blubber_core::raw::ListEdit::Remove(count - 1), 0, u32::MAX)
            .inspect_err(|error| {
                list_pass::poison_source_error(lazy, *error, access.poisoned);
            })?;
        let required = prepared.prepared_len() as usize;
        crate::storage::private::check_limits(required, hard_limit, limit, limit_error)?;
        let width_usize = width as usize;
        let slot_start = span.start as usize + 4 + index * width_usize;
        let slot_end = slot_start + width_usize;
        let last_start = span.start as usize + 4 + (count as usize - 1) * width_usize;
        let last_end = last_start + width_usize;
        let removed = T::read_removed(View::inherited(
            &prepared.inspect_prepared()[slot_start..slot_end],
            child,
            slot_start as u32,
        )?)
        .inspect_err(|error| {
            list_pass::poison_source_error(lazy, *error, access.poisoned);
        })?;
        let plan = prepared.detach();
        let apply_len = plan.required_storage_len() as usize;
        *access.poisoned = true;
        if slot_start != last_start {
            access.bytes.copy_within(last_start..last_end, slot_start);
        }
        let result = begin_unwrapped(access.bytes, plan, apply_len, |dest| {
            assert!(dest.is_empty(), "removal has no input");
            Ok(())
        });
        blubber_core::patch_pass::finish_publication(access.poisoned, result)?;
        Ok(removed)
    }

    #[inline(always)]
    fn splice_fixed_tail_map_range(
        access: crate::storage::private::EditAccess<'_>,
        base: u32,
        used: u32,
        count: usize,
        stride: usize,
        first: usize,
        last: usize,
    ) -> Result<usize> {
        let removed = last - first;
        if removed == 0 {
            return Ok(0);
        }
        let entries_start = base as usize + 4;
        let start = entries_start + first * stride;
        let end = entries_start + last * stride;
        let new_used = used - (removed * stride) as u32;
        *access.poisoned = true;
        if end < used as usize {
            access.bytes.copy_within(end..used as usize, start);
        }
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, (count - removed) as u32, new_used)?;
        Ok(removed)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn search_fixed_tail_range<K: crate::MapKey>(
        bytes: &[u8],
        entries_start: usize,
        count: usize,
        stride: usize,
        lo_init: usize,
        hi_pos_init: Option<usize>,
        in_key: &[u8],
        lazy: bool,
        poisoned: &mut bool,
    ) -> Result<(usize, bool)> {
        let mut lo = lo_init;
        let mut hi = count;
        let mut lo_pos: Option<usize> =
            (lo_init > 0).then(|| entries_start + (lo_init - 1) * stride);
        let mut hi_pos: Option<usize> = hi_pos_init;
        #[cfg(any(test, blubber_progress_guards))]
        let mut budget = crate::schema::work::LoopBudget::new(32);
        while lo < hi {
            #[cfg(any(test, blubber_progress_guards))]
            budget.step();
            let mid = lo + ((hi - lo) >> 1);
            let pos = entries_start + mid * stride;
            let cand = &bytes[pos..][..K::SIZE as usize];
            if !const { crate::codecs::is_unrestricted_key::<K>() } {
                K::decode_key(cand)
                    .map_err(|error| error.rebase(pos as u32))
                    .inspect_err(|error| {
                        list_pass::poison_source_error(lazy, *error, poisoned);
                    })?;
            }
            if let Some(prev) = lo_pos {
                match crate::readers::compare_keys_fast(&bytes[prev..][..K::SIZE as usize], cand) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => {
                        let err = Error::new(ErrorKind::DuplicateKey, pos as u32);
                        list_pass::poison_source_error(lazy, err, poisoned);
                        return Err(err);
                    }
                    core::cmp::Ordering::Greater => {
                        let err = Error::new(ErrorKind::UnsortedKeys, pos as u32);
                        list_pass::poison_source_error(lazy, err, poisoned);
                        return Err(err);
                    }
                }
            }
            if let Some(next) = hi_pos {
                match crate::readers::compare_keys_fast(cand, &bytes[next..][..K::SIZE as usize]) {
                    core::cmp::Ordering::Less => {}
                    core::cmp::Ordering::Equal => {
                        let err = Error::new(ErrorKind::DuplicateKey, next as u32);
                        list_pass::poison_source_error(lazy, err, poisoned);
                        return Err(err);
                    }
                    core::cmp::Ordering::Greater => {
                        let err = Error::new(ErrorKind::UnsortedKeys, next as u32);
                        list_pass::poison_source_error(lazy, err, poisoned);
                        return Err(err);
                    }
                }
            }
            match crate::readers::compare_keys_fast(cand, in_key) {
                core::cmp::Ordering::Equal => return Ok((mid, true)),
                core::cmp::Ordering::Less => {
                    lo_pos = Some(pos);
                    lo = mid + 1;
                }
                core::cmp::Ordering::Greater => {
                    hi_pos = Some(pos);
                    hi = mid;
                }
            }
        }
        Ok((lo, false))
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_remove_range<K: crate::MapKey, V: Schema>(
        &mut self,
        first: u32,
        last: u32,
    ) -> Result<bool> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(false);
        };
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(false);
        };
        let first_usize = first as usize;
        let last_usize = last as usize;
        if first_usize > last_usize || last_usize > count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        access.check_limits(used as usize)?;
        Self::splice_fixed_tail_map_range(
            access,
            base,
            used,
            count,
            stride,
            first_usize,
            last_usize,
        )?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_pop_n<K: crate::MapKey, V: Schema>(
        &mut self,
        n: usize,
        last: bool,
    ) -> Result<Option<usize>> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let Some((access, _child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        access.check_limits(used as usize)?;
        let removed = n.min(count);
        let (first, end) = if last {
            (count - removed, count)
        } else {
            (0, removed)
        };
        Self::splice_fixed_tail_map_range(access, base, used, count, stride, first, end).map(Some)
    }

    #[inline(always)]
    fn validate_fixed_tail_value<V: Schema>(
        bytes: &[u8],
        val_start: usize,
        width: u32,
        child: CheckedLayout<'static>,
        lazy: bool,
        poisoned: &mut bool,
    ) -> Result<()> {
        let view = View::admitted_flat(
            &bytes[val_start..val_start + width as usize],
            child,
            val_start as u32,
        );
        let _ = V::read_removed(view).inspect_err(|err| {
            list_pass::poison_source_error(lazy, *err, poisoned);
        })?;
        Ok(())
    }

    #[inline(always)]
    fn preflight_fixed_tail_map_grow(
        access: crate::storage::private::EditAccess<'_>,
        count: usize,
        used: u32,
        new_keys: usize,
        stride: usize,
    ) -> Result<(u32, u32, bool)> {
        let new_count =
            crate::schema::checked_add(count as u32, blubber_core::checked_u32(new_keys)?)?;
        let add_bytes = crate::schema::mul(blubber_core::checked_u32(new_keys)?, stride as u32)?;
        let new_used = crate::schema::checked_add(used, add_bytes)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        if add_bytes > 0 {
            access.preflight.check(new_used as usize)?;
        }
        let need_resize = new_used as usize > access.bytes.len();
        Ok((new_count, new_used, need_resize))
    }

    #[inline]
    fn reopen_fixed_tail_after_resize(
        &mut self,
        base: u32,
        used: u32,
        count: usize,
        new_used: u32,
        need_resize: bool,
    ) -> Result<crate::storage::private::EditAccess<'_>> {
        if need_resize {
            self.store.resize(new_used as usize)?;
        }
        let access = self.store.edit_access_open()?;
        if access.bytes.len() < new_used as usize {
            if access.bytes.len() < used as usize {
                *access.poisoned = true;
            }
            return Err(ErrorKind::InvalidPlan.into());
        }
        if need_resize {
            let current_used =
                blubber_core::raw::account_used(access.bytes, self.discriminator, self.minimum)
                    .map_err(|error| {
                        list_pass::poison_source_error(self.lazy, error, access.poisoned);
                        Error::from(ErrorKind::InvalidPlan)
                    })?;
            if current_used != used || blubber_core::read_u32(access.bytes, base)? != count as u32 {
                *access.poisoned = true;
                return Err(ErrorKind::InvalidPlan.into());
            }
        }
        Ok(access)
    }

    /// O(N + K) in-place sorted merge on a fixed tail map.
    ///
    /// Caller must have already verified that `entries` has strictly increasing
    /// canonical keys. Returns `Ok(Some(inserted_new_count))` on fast-path hit.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_extend_sorted<K: crate::MapKey, V: Schema>(
        &mut self,
        entries: &[(K, V::Init<'_>)],
    ) -> Result<Option<usize>> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        let unrestricted =
            const { crate::codecs::is_unrestricted_key::<K>() && V::__ENCODER_AUDITED };
        let was_ingress = self.has_ingress();
        let lazy = self.lazy;
        if !unrestricted || (!lazy && !was_ingress) {
            return Ok(None);
        }
        let Some((access, child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        let entries_start = base as usize + 4;
        let key_len = K::SIZE as usize;
        if entries.is_empty() {
            access.check_limits(used as usize)?;
            return Ok(Some(0));
        }
        if !V::__MEASURE_REUSABLE {
            for (_, v) in entries {
                if V::measure(v)? != width {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
            }
        }
        // Sparse fast path: plan small batches into large maps (K <= 64 and K*8 < N)
        // in O(K log(N/K)) with monotone binary search so Pass 2 shifts contiguous
        // runs once. Checked mode only reaches here with `was_ingress`; lazy mode
        // validates O(1) endpoints, binary-search probe ordering, immediate
        // neighbors, and overwritten values before resize or writes.
        if entries.len() <= 64 && entries.len() * 8 < count && count >= 64 {
            if !was_ingress && count >= 2 {
                Self::check_key_pair_order(
                    access.bytes,
                    entries_start,
                    entries_start + (count - 1) * stride,
                    key_len,
                    lazy,
                    access.poisoned,
                )?;
            }
            let mut plan = [(0u32, false); 64];
            let mut new_keys = 0usize;
            let mut lo_min = 0usize;
            for (j, (key, _)) in entries.iter().enumerate() {
                let encoded = crate::codecs::KeyBytes::encode(key);
                let (pos, found) = Self::search_fixed_tail_range::<K>(
                    access.bytes,
                    entries_start,
                    count,
                    stride,
                    lo_min,
                    None,
                    encoded.as_slice(),
                    lazy,
                    access.poisoned,
                )?;
                plan[j] = (pos as u32, found);
                if found {
                    if !was_ingress {
                        if pos > 0 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + (pos - 1) * stride,
                                entries_start + pos * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        if pos + 1 < count {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + pos * stride,
                                entries_start + (pos + 1) * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        Self::validate_fixed_tail_value::<V>(
                            access.bytes,
                            entries_start + pos * stride + key_len,
                            width,
                            child,
                            lazy,
                            access.poisoned,
                        )?;
                    }
                    lo_min = pos + 1;
                } else {
                    if !was_ingress {
                        if pos == 0 && count >= 2 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start,
                                entries_start + stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        if pos == count && lo_min < count && count >= 2 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + (count - 2) * stride,
                                entries_start + (count - 1) * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                    }
                    new_keys += 1;
                    lo_min = pos;
                }
            }
            let (new_count, new_used, need_resize) =
                Self::preflight_fixed_tail_map_grow(access, count, used, new_keys, stride)?;
            let access =
                self.reopen_fixed_tail_after_resize(base, used, count, new_used, need_resize)?;
            *access.poisoned = true;
            let mut oi = count;
            let mut wi = new_count as usize;
            for j in (0..entries.len()).rev() {
                let (pos, found) = (plan[j].0 as usize, plan[j].1);
                let run_start = if found { pos + 1 } else { pos };
                let run_len = oi - run_start;
                if run_len > 0 {
                    wi -= run_len;
                    if run_start != wi {
                        access.bytes.copy_within(
                            entries_start + run_start * stride..entries_start + oi * stride,
                            entries_start + wi * stride,
                        );
                    }
                }
                oi = pos;
                wi -= 1;
                let dst = entries_start + wi * stride;
                let encoded = crate::codecs::KeyBytes::encode(&entries[j].0);
                access.bytes[dst..][..K::SIZE as usize].copy_from_slice(encoded.as_slice());
                V::encode(
                    &entries[j].1,
                    &mut access.bytes[dst + key_len..dst + stride],
                );
            }
            Self::publish_fixed_tail(access, base, new_count, new_used)?;
            return Ok(Some(new_keys));
        }
        // Dense path: count brand-new incoming keys while verifying existing map
        // strict ascending order (and overwritten values) in the same linear pass.
        let mut new_keys = 0usize;
        let mut i = 0usize;
        let mut j = 0usize;
        let mut prev_pos: Option<usize> = None;
        let mut in_encoded = crate::codecs::KeyBytes::encode(&entries[0].0);
        #[cfg(any(test, blubber_progress_guards))]
        let mut pass1_budget = crate::schema::work::LoopBudget::new(
            count
                .saturating_add(entries.len())
                .saturating_mul(2)
                .saturating_add(4),
        );
        while i < count {
            #[cfg(any(test, blubber_progress_guards))]
            pass1_budget.step();
            let old_pos = entries_start + i * stride;
            let old_key = &access.bytes[old_pos..][..K::SIZE as usize];
            if !was_ingress {
                if let Some(prev) = prev_pos {
                    let prev_key = &access.bytes[prev..][..K::SIZE as usize];
                    match crate::readers::compare_keys_fast(prev_key, old_key) {
                        core::cmp::Ordering::Less => {}
                        core::cmp::Ordering::Equal => {
                            let err = Error::new(ErrorKind::DuplicateKey, old_pos as u32);
                            list_pass::poison_source_error(lazy, err, access.poisoned);
                            return Err(err);
                        }
                        core::cmp::Ordering::Greater => {
                            let err = Error::new(ErrorKind::UnsortedKeys, old_pos as u32);
                            list_pass::poison_source_error(lazy, err, access.poisoned);
                            return Err(err);
                        }
                    }
                }
                prev_pos = Some(old_pos);
            }
            while j < entries.len() {
                #[cfg(any(test, blubber_progress_guards))]
                pass1_budget.step();
                match crate::readers::compare_keys_fast(old_key, in_encoded.as_slice()) {
                    core::cmp::Ordering::Less => break,
                    core::cmp::Ordering::Equal => {
                        if !was_ingress {
                            Self::validate_fixed_tail_value::<V>(
                                access.bytes,
                                old_pos + key_len,
                                width,
                                child,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        j += 1;
                        if j < entries.len() {
                            in_encoded = crate::codecs::KeyBytes::encode(&entries[j].0);
                        }
                        break;
                    }
                    core::cmp::Ordering::Greater => {
                        new_keys += 1;
                        j += 1;
                        if j < entries.len() {
                            in_encoded = crate::codecs::KeyBytes::encode(&entries[j].0);
                        }
                    }
                }
            }
            i += 1;
            if j == entries.len() && was_ingress {
                break;
            }
        }
        new_keys += entries.len() - j;

        let (new_count, new_used, need_resize) =
            Self::preflight_fixed_tail_map_grow(access, count, used, new_keys, stride)?;
        let access =
            self.reopen_fixed_tail_after_resize(base, used, count, new_used, need_resize)?;

        // Pass 2: backwards two-pointer in-place merge with run-coalesced moves
        // (collapses O(N) memmove syscalls into at most K syscalls on SBF).
        *access.poisoned = true;
        let mut oi = count;
        let mut ni = entries.len();
        let mut wi = new_count as usize;
        #[cfg(any(test, blubber_progress_guards))]
        let mut pass2_budget = crate::schema::work::LoopBudget::new(
            count
                .saturating_add(entries.len())
                .saturating_mul(2)
                .saturating_add(4),
        );
        while ni > 0 {
            #[cfg(any(test, blubber_progress_guards))]
            pass2_budget.step();
            let entry = &entries[ni - 1];
            let encoded = crate::codecs::KeyBytes::encode(&entry.0);
            let in_key = encoded.as_slice();
            let run_end = oi;
            let mut eq = false;
            while oi > 0 {
                #[cfg(any(test, blubber_progress_guards))]
                pass2_budget.step();
                let old_pos = entries_start + (oi - 1) * stride;
                let old_key = &access.bytes[old_pos..][..K::SIZE as usize];
                match crate::readers::compare_keys_fast(old_key, in_key) {
                    core::cmp::Ordering::Greater => oi -= 1,
                    core::cmp::Ordering::Equal => {
                        eq = true;
                        break;
                    }
                    core::cmp::Ordering::Less => break,
                }
            }
            let run_len = run_end - oi;
            if run_len > 0 {
                wi -= run_len;
                if oi != wi {
                    access.bytes.copy_within(
                        entries_start + oi * stride..entries_start + run_end * stride,
                        entries_start + wi * stride,
                    );
                }
            }
            if eq {
                oi -= 1;
            }
            wi -= 1;
            ni -= 1;
            let dst = entries_start + wi * stride;
            access.bytes[dst..][..K::SIZE as usize].copy_from_slice(in_key);
            V::encode(&entry.1, &mut access.bytes[dst + key_len..dst + stride]);
        }
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(Some(new_keys))
    }

    /// O(N + K) in-place sorted batch removal on a fixed tail map.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_tail_map_remove_sorted<K: crate::MapKey, V: Schema>(
        &mut self,
        keys: &[K],
    ) -> Result<Option<usize>> {
        let Some(width) = V::FIXED_SIZE else {
            return Ok(None);
        };
        let unrestricted =
            const { crate::codecs::is_unrestricted_key::<K>() && V::__ENCODER_AUDITED };
        let was_ingress = self.has_ingress();
        let lazy = self.lazy;
        if !unrestricted || (!lazy && !was_ingress) {
            return Ok(None);
        }
        let Some((access, child, base, used, count, stride)) =
            self.fixed_tail_map_open(K::SIZE, width)?
        else {
            return Ok(None);
        };
        let entries_start = base as usize + 4;
        let key_len = K::SIZE as usize;
        access.check_limits(used as usize)?;
        if keys.is_empty() || count == 0 {
            return Ok(Some(0));
        }
        // Sparse fast path: locate removed indices in O(K log(N/K)) and compact
        // kept runs left. Checked mode only reaches here with `was_ingress`; lazy
        // mode validates O(1) endpoints, binary-search probe ordering, immediate
        // neighbors, and removed values before mutating storage.
        if keys.len() <= 64 && keys.len() * 8 < count && count >= 64 {
            if !was_ingress && count >= 2 {
                Self::check_key_pair_order(
                    access.bytes,
                    entries_start,
                    entries_start + (count - 1) * stride,
                    key_len,
                    lazy,
                    access.poisoned,
                )?;
            }
            let mut drop_idx = [0u32; 64];
            let mut drop_n = 0usize;
            let mut lo_min = 0usize;
            for key in keys {
                let encoded = crate::codecs::KeyBytes::encode(key);
                let (pos, found) = Self::search_fixed_tail_range::<K>(
                    access.bytes,
                    entries_start,
                    count,
                    stride,
                    lo_min,
                    None,
                    encoded.as_slice(),
                    lazy,
                    access.poisoned,
                )?;
                if found {
                    if !was_ingress {
                        if pos > 0 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + (pos - 1) * stride,
                                entries_start + pos * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        if pos + 1 < count {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + pos * stride,
                                entries_start + (pos + 1) * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        Self::validate_fixed_tail_value::<V>(
                            access.bytes,
                            entries_start + pos * stride + key_len,
                            width,
                            child,
                            lazy,
                            access.poisoned,
                        )?;
                    }
                    drop_idx[drop_n] = pos as u32;
                    drop_n += 1;
                    lo_min = pos + 1;
                } else {
                    if !was_ingress {
                        if pos == 0 && count >= 2 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start,
                                entries_start + stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                        if pos == count && lo_min < count && count >= 2 {
                            Self::check_key_pair_order(
                                access.bytes,
                                entries_start + (count - 2) * stride,
                                entries_start + (count - 1) * stride,
                                key_len,
                                lazy,
                                access.poisoned,
                            )?;
                        }
                    }
                    lo_min = pos;
                }
            }
            if drop_n == 0 {
                return Ok(Some(0));
            }
            *access.poisoned = true;
            let mut w = drop_idx[0] as usize;
            let mut run_start = w + 1;
            for &idx in &drop_idx[1..drop_n] {
                let r = idx as usize;
                let run_len = r - run_start;
                if run_len > 0 {
                    access.bytes.copy_within(
                        entries_start + run_start * stride..entries_start + r * stride,
                        entries_start + w * stride,
                    );
                    w += run_len;
                }
                run_start = r + 1;
            }
            let tail_len = count - run_start;
            if tail_len > 0 {
                access.bytes.copy_within(
                    entries_start + run_start * stride..entries_start + count * stride,
                    entries_start + w * stride,
                );
                w += tail_len;
            }
            let new_used = used - (drop_n * stride) as u32;
            access.bytes[new_used as usize..used as usize].fill(0);
            Self::publish_fixed_tail(access, base, w as u32, new_used)?;
            return Ok(Some(drop_n));
        }
        if !was_ingress {
            let mut prev_pos: Option<usize> = None;
            let mut kj = 0usize;
            let mut k_enc = crate::codecs::KeyBytes::encode(&keys[0]);
            #[cfg(any(test, blubber_progress_guards))]
            let mut check_budget = crate::schema::work::LoopBudget::new(
                count
                    .saturating_add(keys.len())
                    .saturating_mul(2)
                    .saturating_add(4),
            );
            for i in 0..count {
                let pos = entries_start + i * stride;
                let cur_key = &access.bytes[pos..][..K::SIZE as usize];
                if let Some(prev) = prev_pos {
                    match crate::readers::compare_keys_fast(
                        &access.bytes[prev..][..K::SIZE as usize],
                        cur_key,
                    ) {
                        core::cmp::Ordering::Less => {}
                        core::cmp::Ordering::Equal => {
                            let err = Error::new(ErrorKind::DuplicateKey, pos as u32);
                            list_pass::poison_source_error(lazy, err, access.poisoned);
                            return Err(err);
                        }
                        core::cmp::Ordering::Greater => {
                            let err = Error::new(ErrorKind::UnsortedKeys, pos as u32);
                            list_pass::poison_source_error(lazy, err, access.poisoned);
                            return Err(err);
                        }
                    }
                }
                prev_pos = Some(pos);
                while kj < keys.len() {
                    #[cfg(any(test, blubber_progress_guards))]
                    check_budget.step();
                    match crate::readers::compare_keys_fast(cur_key, k_enc.as_slice()) {
                        core::cmp::Ordering::Less => break,
                        core::cmp::Ordering::Equal => {
                            Self::validate_fixed_tail_value::<V>(
                                access.bytes,
                                pos + key_len,
                                width,
                                child,
                                lazy,
                                access.poisoned,
                            )?;
                            kj += 1;
                            if kj < keys.len() {
                                k_enc = crate::codecs::KeyBytes::encode(&keys[kj]);
                            }
                            break;
                        }
                        core::cmp::Ordering::Greater => {
                            kj += 1;
                            if kj < keys.len() {
                                k_enc = crate::codecs::KeyBytes::encode(&keys[kj]);
                            }
                        }
                    }
                }
            }
        }
        let mut r = 0usize;
        let mut w = 0usize;
        let mut k = 0usize;
        let mut run_start = 0usize;
        let mut poisoned_armed = false;
        let mut k_encoded = crate::codecs::KeyBytes::encode(&keys[0]);
        #[cfg(any(test, blubber_progress_guards))]
        let mut compact_budget = crate::schema::work::LoopBudget::new(
            count
                .saturating_add(keys.len())
                .saturating_mul(2)
                .saturating_add(4),
        );
        while r < count && k < keys.len() {
            #[cfg(any(test, blubber_progress_guards))]
            compact_budget.step();
            let r_pos = entries_start + r * stride;
            let cur_key = &access.bytes[r_pos..][..K::SIZE as usize];
            let mut drop_this = false;
            while k < keys.len() {
                #[cfg(any(test, blubber_progress_guards))]
                compact_budget.step();
                match crate::readers::compare_keys_fast(cur_key, k_encoded.as_slice()) {
                    core::cmp::Ordering::Less => break,
                    core::cmp::Ordering::Equal => {
                        drop_this = true;
                        k += 1;
                        if k < keys.len() {
                            k_encoded = crate::codecs::KeyBytes::encode(&keys[k]);
                        }
                        break;
                    }
                    core::cmp::Ordering::Greater => {
                        k += 1;
                        if k < keys.len() {
                            k_encoded = crate::codecs::KeyBytes::encode(&keys[k]);
                        }
                    }
                }
            }
            if drop_this {
                let run_len = r - run_start;
                if run_len > 0 {
                    if w != run_start {
                        if !poisoned_armed {
                            *access.poisoned = true;
                            poisoned_armed = true;
                        }
                        access.bytes.copy_within(
                            entries_start + run_start * stride..entries_start + r * stride,
                            entries_start + w * stride,
                        );
                    }
                    w += run_len;
                }
                run_start = r + 1;
            }
            r += 1;
        }
        let tail_len = count - run_start;
        if tail_len > 0 {
            if w != run_start {
                if !poisoned_armed {
                    *access.poisoned = true;
                    poisoned_armed = true;
                }
                access.bytes.copy_within(
                    entries_start + run_start * stride..entries_start + count * stride,
                    entries_start + w * stride,
                );
            }
            w += tail_len;
        }
        let removed = count - w;
        if removed == 0 {
            return Ok(Some(0));
        }
        let new_used = used - (removed * stride) as u32;
        if !poisoned_armed {
            *access.poisoned = true;
        }
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, w as u32, new_used)?;
        Ok(Some(removed))
    }

    #[inline(always)]
    fn check_key_pair_order_typed<K: crate::MapKey>(
        bytes: &[u8],
        prev_pos: usize,
        curr_pos: usize,
        lazy: bool,
        poisoned: &mut bool,
    ) -> Result<()> {
        let key_len = K::SIZE as usize;
        if !const { crate::codecs::is_unrestricted_key::<K>() } {
            K::decode_key(&bytes[prev_pos..prev_pos + key_len])
                .map_err(|error| error.rebase(prev_pos as u32))
                .inspect_err(|error| {
                    list_pass::poison_source_error(lazy, *error, poisoned);
                })?;
            K::decode_key(&bytes[curr_pos..curr_pos + key_len])
                .map_err(|error| error.rebase(curr_pos as u32))
                .inspect_err(|error| {
                    list_pass::poison_source_error(lazy, *error, poisoned);
                })?;
        }
        Self::check_key_pair_order(bytes, prev_pos, curr_pos, key_len, lazy, poisoned)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn try_fixed_map<K: crate::MapKey, T: Schema>(
        &mut self,
        key: &[u8],
        input: &T::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        let was_ingress = self.has_ingress();
        let lazy = self.lazy;
        if key.len() != K::SIZE as usize || (!lazy && !was_ingress) {
            return Ok(false);
        }
        if self.path_error.is_some() {
            return Ok(false);
        }
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
        if lazy && !was_ingress {
            let Some((access, _child, base, _used, count, stride)) =
                self.fixed_tail_map_open(K::SIZE, width)?
            else {
                return Ok(false);
            };
            let entries_start = base as usize + 4;
            if count >= 2 {
                Self::check_key_pair_order_typed::<K>(
                    access.bytes,
                    entries_start,
                    entries_start + (count - 1) * stride,
                    lazy,
                    access.poisoned,
                )?;
            }
            let (pos, found) = Self::search_fixed_tail_range::<K>(
                access.bytes,
                entries_start,
                count,
                stride,
                0,
                None,
                key,
                lazy,
                access.poisoned,
            )?;
            if found {
                if pos > 0 {
                    Self::check_key_pair_order_typed::<K>(
                        access.bytes,
                        entries_start + (pos - 1) * stride,
                        entries_start + pos * stride,
                        lazy,
                        access.poisoned,
                    )?;
                }
                if pos + 1 < count {
                    Self::check_key_pair_order_typed::<K>(
                        access.bytes,
                        entries_start + pos * stride,
                        entries_start + (pos + 1) * stride,
                        lazy,
                        access.poisoned,
                    )?;
                }
                return Ok(false);
            }
            if pos == 0 && count >= 2 {
                Self::check_key_pair_order_typed::<K>(
                    access.bytes,
                    entries_start,
                    entries_start + stride,
                    lazy,
                    access.poisoned,
                )?;
            } else if pos == count && count >= 2 {
                Self::check_key_pair_order_typed::<K>(
                    access.bytes,
                    entries_start + (count - 2) * stride,
                    entries_start + (count - 1) * stride,
                    lazy,
                    access.poisoned,
                )?;
            }
        }
        let access = self.store.edit_access_open()?;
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
        crate::storage::private::check_limits(
            required,
            access.hard_limit,
            access.limit,
            access.limit_error,
        )?;
        #[cfg(feature = "pinocchio")]
        access.preflight.check(required)?;
        if T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        self.flags &= !FLAG_INGRESS;
        *access.poisoned = true;
        T::encode(input, tail.destination());
        tail.finish();
        *access.poisoned = false;
        Ok(true)
    }
    #[inline]
    pub(crate) fn try_tail<T: Schema>(
        &mut self,
        key: Option<&[u8]>,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        let Some(width) = T::FIXED_SIZE else {
            return Ok(false);
        };
        let access = self.store.edit_access_open()?;
        if self.path_error.is_some() {
            return Ok(false);
        }
        self.flags &= !FLAG_INGRESS;
        let Some(declaration) = self.path.direct_field() else {
            return Ok(false);
        };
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
        crate::storage::private::check_limits(
            required,
            access.hard_limit,
            access.limit,
            access.limit_error,
        )?;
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
        if let Some(width) = T::FIXED_SIZE {
            if core::mem::size_of::<R>() <= 512 {
                match (&operation, input) {
                    (ListRequest::Remove(index), None) => {
                        if let Some(result) =
                            self.try_tail_remove(*index, None, &mut read_removed)?
                        {
                            return Ok(result);
                        }
                    }
                    (ListRequest::Pop, None) if core::mem::size_of::<R>() <= 32 => {
                        if let Some(result) =
                            self.try_fixed_tail_list_pop(width, &mut read_removed)?
                        {
                            return Ok(result);
                        }
                    }
                    (ListRequest::Replace(index), Some(value))
                        if self.try_fixed_tail_list_replace::<T>(*index, width, value)? =>
                    {
                        return read_removed.take().expect("one removal reader")(None);
                    }
                    (ListRequest::Insert(index), Some(value))
                        if self.try_fixed_tail_list_insert::<T>(*index, width, value)? =>
                    {
                        return read_removed.take().expect("one removal reader")(None);
                    }
                    (ListRequest::Clear, None)
                        if self.try_fixed_tail_list_truncate(0, width)? =>
                    {
                        return read_removed.take().expect("one removal reader")(None);
                    }
                    (ListRequest::Truncate(len), None)
                        if self.try_fixed_tail_list_truncate(*len, width)? =>
                    {
                        return read_removed.take().expect("one removal reader")(None);
                    }
                    (ListRequest::RemoveRange(first, last), None)
                        if self.try_fixed_tail_list_remove_range(*first, *last, width)? =>
                    {
                        return read_removed.take().expect("one removal reader")(None);
                    }
                    _ => {}
                }
            }
        }
        self.list_edit::<T, R>(
            operation,
            input,
            read_removed.expect("unused removal reader"),
        )
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_fixed_tail_list_pop<R>(
        &mut self,
        width: u32,
        read_removed: &mut Option<impl FnOnce(Option<View<'_>>) -> Result<R>>,
    ) -> Result<Option<R>> {
        if core::mem::size_of::<R>() > 32 {
            return Ok(None);
        }
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(None);
        }
        let lazy = self.lazy;
        let Some((access, child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(None);
        };
        access.check_limits(used as usize)?;
        if count == 0 {
            return Ok(Some(read_removed.take().expect("one removal reader")(
                None,
            )?));
        }
        let start = used - width;
        let view = View::admitted_flat(&access.bytes[start as usize..used as usize], child, start);
        let result =
            read_removed.take().expect("one removal reader")(Some(view)).inspect_err(|error| {
                list_pass::poison_source_error(lazy, *error, access.poisoned);
            })?;
        *access.poisoned = true;
        access.bytes[start as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, count as u32 - 1, start)?;
        Ok(Some(result))
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_fixed_tail_list_replace<T: Schema>(
        &mut self,
        index: usize,
        width: u32,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        if index >= count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        access.check_limits(used as usize)?;
        if !T::__MEASURE_REUSABLE && T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let start = base as usize + 4 + index * width as usize;
        let end = start + width as usize;
        if T::__ENCODER_AUDITED {
            Self::encode_list_child::<T>(input, &mut access.bytes[start..end]);
        } else {
            *access.poisoned = true;
            Self::encode_list_child::<T>(input, &mut access.bytes[start..end]);
            *access.poisoned = false;
        }
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_fixed_tail_list_insert<T: Schema>(
        &mut self,
        index: usize,
        width: u32,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        if index > count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let new_count = crate::schema::checked_add(count as u32, 1)?;
        let new_used = crate::schema::checked_add(used, width)?;
        access.check_limits(new_used as usize)?;
        #[cfg(feature = "pinocchio")]
        access.preflight.check(new_used as usize)?;
        if new_used as usize > access.bytes.len() {
            return Ok(false);
        }
        if !T::__MEASURE_REUSABLE && T::measure(input)? != width {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let start = base as usize + 4 + index * width as usize;
        let end = start + width as usize;
        *access.poisoned = true;
        if start < used as usize {
            access.bytes.copy_within(start..used as usize, end);
        }
        Self::encode_list_child::<T>(input, &mut access.bytes[start..end]);
        Self::publish_fixed_tail(access, base, new_count, new_used)?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_fixed_tail_list_truncate(&mut self, len: usize, width: u32) -> Result<bool> {
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        access.check_limits(used as usize)?;
        if len >= count {
            return Ok(true);
        }
        let new_used = base + 4 + len as u32 * width;
        *access.poisoned = true;
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, len as u32, new_used)?;
        Ok(true)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn try_fixed_tail_list_remove_range(
        &mut self,
        first: u32,
        last: u32,
        width: u32,
    ) -> Result<bool> {
        if width == 0 {
            return Err(ErrorKind::InvalidSchema.into());
        }
        if !self.lazy && !self.has_ingress() {
            return Ok(false);
        }
        let Some((access, _child, base, used, count)) = self.fixed_tail_list_open(width)? else {
            return Ok(false);
        };
        let first_usize = first as usize;
        let last_usize = last as usize;
        if first_usize > last_usize || last_usize > count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        access.check_limits(used as usize)?;
        let removed = last_usize - first_usize;
        if removed == 0 {
            return Ok(true);
        }
        let width_usize = width as usize;
        let start = base as usize + 4 + first_usize * width_usize;
        let end = base as usize + 4 + last_usize * width_usize;
        let new_used = used - (removed as u32 * width);
        *access.poisoned = true;
        if end < used as usize {
            access.bytes.copy_within(end..used as usize, start);
        }
        access.bytes[new_used as usize..used as usize].fill(0);
        Self::publish_fixed_tail(access, base, (count - removed) as u32, new_used)?;
        Ok(true)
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
        let Offset::Tail(offset) = self.fixed_offset() else {
            return Ok(false);
        };
        if self.path_error.is_some() || self.selected.header(0) != TAG {
            return Ok(false);
        }
        self.clear_ingress();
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
        let Offset::Tail(offset) = self.fixed_offset() else {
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
        self.clear_ingress();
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
        crate::storage::private::check_limits(
            required,
            access.hard_limit,
            access.limit,
            access.limit_error,
        )?;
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
        if self.path_error.is_some() {
            check_state(self.store, false)?;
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
        self.clear_ingress();
        self.clear_exact();
        let access = self.store.edit_access_open()?;
        let mut detached = None;
        stage_bytes::<LIST_FRAME, _, _, _>(
            self.lazy,
            access,
            (self.discriminator, self.minimum),
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
            prepare,
            &mut stage,
            &mut detached,
            read_removed,
        )?;
        // The exact byte loan has ended: only a detached Plan can reach growth.
        if detached.is_some() {
            finish_growth(&mut detached, self.store, &mut stage)?;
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
        self.clear_ingress();
        self.clear_exact();
        self.store.reserve(used, additional as usize)
    }

    /// Attempts or schedules physical compaction to the logical account length.
    #[inline(always)]
    pub fn shrink_to_fit(&mut self) -> Result<bool> {
        if !self.is_root() {
            return Err(self.invalid_lifecycle());
        }
        self.clear_ingress();
        self.clear_exact();
        self.store
            .shrink_root(crate::storage::WRITER, self.discriminator, self.minimum)
    }

    /// Completes the storage session, closing a failed root without settlement.
    #[inline(always)]
    pub fn commit(&mut self) -> Result<CommitInfo> {
        if !self.is_root() {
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
        if self.is_root() {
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
fn validate_load<S: RootSchema>(
    store: &mut dyn WriteStorage,
    discriminator: [u8; 8],
) -> Result<()> {
    View::load::<S>(store.read_admission(true)?, discriminator)?;
    store.set_poisoned(false);
    Ok(())
}

#[inline(always)]
fn check_state(store: &dyn WriteStorage, allow_poison: bool) -> Result<()> {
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
    store: &mut dyn WriteStorage,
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
    store: &mut dyn WriteStorage,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    if let Err(error) = store.resize(required) {
        if !store.is_closed() {
            let access = store.edit_access();
            plan.check_detached_error(access.bytes, access.poisoned)?;
        }
        return Err(error);
    }
    let access = store.edit_access();
    if access.bytes.len() < required {
        return Err(ErrorKind::InvalidPlan.into());
    }
    *access.poisoned = true;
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
    store: &mut dyn WriteStorage,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    if let Err(error) = store.resize(required) {
        if !store.is_closed() {
            let access = store.edit_access();
            plan.check_detached_error(access.bytes, access.poisoned)?;
        }
        return Err(error);
    }
    let access = store.edit_access();
    if access.bytes.len() < required {
        return Err(ErrorKind::InvalidPlan.into());
    }
    *access.poisoned = true;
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
    store: &mut dyn WriteStorage,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    store.resize(required)?;
    let access = store.exact_access();
    if access.bytes.len() < required {
        return Err(ErrorKind::InvalidPlan.into());
    }
    *access.poisoned = true;
    let result = begin_unwrapped(access.bytes, plan, required, encode);
    blubber_core::patch_pass::finish_publication(access.poisoned, result)
}

#[cfg_attr(target_os = "solana", inline(never))]
fn begin_unwrapped(
    bytes: &mut [u8],
    plan: Plan<'_>,
    required: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<()>,
) -> Result<()> {
    complete_apply(
        blubber_core::raw::begin_apply(&mut bytes[..required], plan),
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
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
        detached,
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
    detached: &mut Option<DetachedEdit<'static>>,
    measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
) -> Result<()> {
    if let (true, Err(error)) = (lazy, &resolved) {
        list_pass::source::<()>(Err(*error), poisoned)?;
    }
    let resolved = resolved?;
    replace_selected::<SOURCE, _, _>(lazy, resolved, poisoned, limits, stage, detached, measure)
}

#[cfg_attr(target_os = "solana", inline(never))]
fn replace_selected<const SOURCE: bool, I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    detached: &mut Option<DetachedEdit<'static>>,
    measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
) -> Result<()> {
    let (span, layout) = resolved.selection();
    let bytes = &resolved.inspect_resolved()[span.start as usize..span.end as usize];
    let view = View::inherited(bytes, layout, span.start)?;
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
        return Ok(());
    }
    replace_different(
        lazy, resolved, poisoned, limits, stage, detached, len, input, span,
    )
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
    detached: &mut Option<DetachedEdit<'static>>,
    len: u32,
    input: I,
    span: Span,
) -> Result<()> {
    replace_different_body::<true, _, _>(
        lazy, resolved, poisoned, limits, stage, detached, len, input, span,
    )
}

#[cfg_attr(target_os = "solana", inline(never))]
#[allow(clippy::too_many_arguments)]
fn replace_different_fallback<I, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    detached: &mut Option<DetachedEdit<'static>>,
    len: u32,
    input: I,
) -> Result<()> {
    let prepared = prepare_replacement(resolved, len, input);
    stage_prepared::<false, _, _, _>(
        lazy,
        prepared,
        poisoned,
        limits,
        stage,
        detached,
        |_, _, _| Ok(()),
    )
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
    detached: &mut Option<DetachedEdit<'static>>,
    len: u32,
    input: I,
    span: Span,
) -> Result<()> {
    replace_different_body::<false, _, _>(
        lazy, resolved, poisoned, limits, stage, detached, len, input, span,
    )
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn replace_different_body<
    const INLINE_NONZERO_FALLBACK: bool,
    I,
    E: FnOnce(I, &mut [u8]) -> Result<()>,
>(
    lazy: bool,
    resolved: blubber_core::raw::Resolved<'_>,
    poisoned: &mut bool,
    limits: (usize, usize, ErrorKind),
    stage: &mut LoanStage<'_, I, (), E>,
    detached: &mut Option<DetachedEdit<'static>>,
    len: u32,
    input: I,
    _span: Span,
) -> Result<()> {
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
        return Ok(());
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
        return Ok(());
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
        *detached = Some(DetachedEdit::Subtree(plan));
        return Ok(());
    }
    if INLINE_NONZERO_FALLBACK && core::mem::size_of::<I>() > 0 {
        let prepared = prepare_replacement(resolved, len, input);
        stage_prepared::<false, _, _, _>(
            lazy,
            prepared,
            poisoned,
            limits,
            stage,
            detached,
            |_, _, _| Ok(()),
        )
    } else {
        replace_different_fallback(
            lazy, resolved, poisoned, limits, stage, detached, len, input,
        )
    }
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
    stage_selected::<LIST_FRAME, _, _, _>(
        lazy,
        result?,
        poisoned,
        limits,
        stage,
        detached,
        read_removed,
    )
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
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
                detached,
                read_removed,
            ),
            PreparedEdit::Ancestors(prepared) => {
                let mut slot = Some((PreparedEdit::Ancestors(prepared), input));
                let mut ctx = StageContext {
                    lazy,
                    poisoned,
                    limits: (hard_limit, limit, limit_error),
                };
                stage_selected_outlined(&mut ctx, &mut slot, stage, detached, read_removed)
            }
        },
        (8, _, _) => {
            let mut slot = Some((prepared, input));
            let mut ctx = StageContext {
                lazy,
                poisoned,
                limits: (hard_limit, limit, limit_error),
            };
            stage_selected_outlined(&mut ctx, &mut slot, stage, detached, read_removed)
        }
        _ => stage_selected_body(
            lazy,
            (prepared, input),
            poisoned,
            (hard_limit, limit, limit_error),
            stage,
            detached,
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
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
        return Ok(());
    }
    if required <= prepared.inspect_prepared().len() {
        *poisoned = true;
        let encode = stage.encode.take().expect("one prepared encoder");
        complete_apply(prepared.begin_prepared(), |destination| {
            encode(input, destination)
        })?;
        *poisoned = false;
        Ok(())
    } else {
        stage.input = Some(input);
        *detached = Some(DetachedEdit::Strict(prepared.detach()));
        Ok(())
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
    let prepared = prepared.take().expect("one prepared edit");
    stage_selected_body(
        ctx.lazy,
        prepared,
        ctx.poisoned,
        ctx.limits,
        stage,
        detached,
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
    detached: &mut Option<DetachedEdit<'key>>,
    read_removed: impl FnOnce(Option<Span>, &[u8], &I) -> Result<R>,
) -> Result<()> {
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
        return Ok(());
    }
    if required <= prepared.inspect_prepared().len() {
        *poisoned = true;
        let encode = stage.encode.take().expect("one prepared encoder");
        complete_prepared(prepared, poisoned, |destination| encode(input, destination))?;
        *poisoned = false;
        Ok(())
    } else {
        stage.input = Some(input);
        *detached = Some(prepared.detach());
        Ok(())
    }
}

#[cfg_attr(target_os = "solana", inline(never))]
fn finish_growth<I, R, E: FnOnce(I, &mut [u8]) -> Result<()>>(
    detached: &mut Option<DetachedEdit<'_>>,
    store: &mut dyn WriteStorage,
    stage: &mut EditStage<I, R, E>,
) -> Result<()> {
    if let Some(plan) = detached.take() {
        let required = plan.required_storage_len() as usize;
        let input = stage.input.take().expect("detached input");
        let encode = stage.encode.take().expect("one detached encoder");
        apply_detached(plan, store, required, |destination| {
            encode(input, destination)
        })?;
    }
    Ok(())
}

// Keep InlinePath::new() padding stores out of AccountEdit::new so LLVM GVN
// forwards Mode::Account across large dispatch functions without outlining
// AccountEdit::new itself.
static EMPTY_PATH: InlinePath = InlinePath::new();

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
