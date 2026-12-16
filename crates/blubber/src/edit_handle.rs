//! Account selections and exclusive exact-region loans share the public handle.

use crate::storage::Backend as WriteStorage;
use blubber_core::{CheckedLayout, Layout};

use crate::edit::{AccountEdit, ListRequest};
use crate::{CommitInfo, Error, ErrorKind, Fixed, Result, RootSchema, Schema, View};

/// An exclusive selection in an account session.
///
/// Structural edits retain the storage borrow and checked integer path. Fixed
/// walks lend exact byte regions instead; their lifetime prevents resizing,
/// closing or advancing the parent while a child remains in use.
pub struct Edit<'a> {
    mode: Mode<'a>,
}

// Full-width tags let SBF forward known modes through fixed projections.
#[repr(usize)]
enum Mode<'a> {
    Account(AccountEdit<'a>),
    Indexed(Option<crate::edit::indexed_walk::IndexedLoan<'a>>),
    Region(Region<'a>),
}

// Reclassifying the string projection avoids transporting the inactive account
// path through every indexed child return on SBF.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StringEdit<'a> {
    General(Edit<'a>),
    Indexed(crate::edit::indexed_walk::IndexedLoan<'a>),
}

impl StringEdit<'_> {
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> StringEdit<'_> {
        match self {
            Self::General(edit) => StringEdit::General(edit.reborrow()),
            Self::Indexed(loan) => StringEdit::Indexed(loan.reborrow()),
        }
    }
    #[inline(always)]
    pub(crate) fn read_str(&self) -> Result<&str> {
        match self {
            Self::General(edit) => read_selected_string(edit),
            Self::Indexed(loan) => loan.read_str(),
        }
    }
    #[inline(always)]
    pub(crate) fn validate_str_source(&mut self) -> Result<()> {
        match self {
            Self::General(edit) => edit.select_source(|edit| {
                let _ = read_selected_string(edit)?;
                Ok(())
            }),
            Self::Indexed(loan) => match loan.read_str() {
                Ok(_) => Ok(()),
                Err(error) => Err(loan.source_error(error)),
            },
        }
    }
    #[inline(always)]
    pub(crate) fn as_str_mut(&mut self) -> Result<&mut str> {
        match self {
            Self::General(edit) => edit.account()?.borrow_str_mut(),
            Self::Indexed(loan) => loan.borrow_str_mut(),
        }
    }
    #[inline(always)]
    pub(crate) fn try_string(&mut self, input: &[u8]) -> Result<bool> {
        match self {
            Self::General(edit) => edit.try_string(input),
            Self::Indexed(loan) => loan.try_string(input),
        }
    }
    #[inline(always)]
    pub(crate) fn replace_bytes(&mut self, input: &[u8]) -> Result<()> {
        match self {
            Self::General(edit) => edit.replace_bytes(input),
            Self::Indexed(loan) => loan.with_account(|edit| edit.replace_bytes(input)),
        }
    }
    #[inline(always)]
    pub(crate) fn replace_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<()> {
        match self {
            Self::General(edit) => edit.replace_source_with(measure, encode),
            Self::Indexed(loan) => loan.replace_source_with(measure, encode),
        }
    }
}

// A usable region is fixed and bytes.len() == layout.header(1). Slot admission,
// checked collection spans and field subloans establish this invariant; only
// error-bearing projections may lack it. No region operation resizes bytes.
pub(crate) struct Region<'a> {
    pub(crate) bytes: &'a mut [u8],
    pub(crate) poisoned: &'a core::cell::Cell<bool>,
    pub(crate) layout: CheckedLayout<'static>,
    pub(crate) base: u32,
    pub(crate) used: u32,
    pub(crate) storage_len: u32,
    pub(crate) policy: WalkPolicy,
    pub(crate) error: Option<Error>,
}

// Keep this policy explicit: bool metadata makes the fixed-walk Result
// much more expensive for the record proofs.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum WalkPolicy {
    Checked,
    Lazy,
}

impl WalkPolicy {
    #[inline(always)]
    pub(crate) fn new(lazy: bool) -> Self {
        if lazy {
            Self::Lazy
        } else {
            Self::Checked
        }
    }
}

pub(crate) struct FixedMeta {
    pub(crate) layout: CheckedLayout<'static>,
    pub(crate) used: u32,
    pub(crate) storage_len: u32,
    pub(crate) end: usize,
    pub(crate) lazy: WalkPolicy,
}

impl FixedMeta {
    #[inline(always)]
    pub(crate) fn region<'a>(
        &self,
        bytes: &'a mut [u8],
        poisoned: &'a core::cell::Cell<bool>,
        base: usize,
    ) -> Region<'a> {
        Region {
            bytes,
            poisoned,
            layout: self.layout,
            base: base.min(u32::MAX as usize) as u32,
            used: self.used,
            storage_len: self.storage_len,
            policy: self.lazy,
            error: None,
        }
    }
}

pub(crate) struct FixedWalk<'a> {
    pub(crate) bytes: &'a mut [u8],
    pub(crate) poisoned: &'a mut bool,
    pub(crate) meta: FixedMeta,
}

pub(crate) struct FixedMapWalk<'a> {
    pub(crate) walk: FixedWalk<'a>,
}

impl FixedMapWalk<'_> {
    #[inline(always)]
    pub(crate) fn native_entry<K: crate::MapKey, V: Schema>(&mut self) -> Result<(K, Region<'_>)> {
        // Clear the suffix before decoding: a codec error or panic exhausts a
        // manual cursor, just as its path-based counterpart does.
        let remaining = core::mem::take(&mut self.walk.bytes);
        let key_base = self.walk.meta.end.wrapping_sub(remaining.len());
        let (bytes, value, tail) = blubber_core::raw::split_fixed_map_entry(
            remaining,
            K::SIZE as usize,
            V::FIXED_SIZE.expect("fixed map schema") as usize,
        );
        let key = match K::decode_key(&bytes[..K::SIZE as usize]) {
            Ok(key) => key,
            Err(error) => {
                let error = error.rebase(key_base.min(u32::MAX as usize) as u32);
                if self.walk.meta.lazy == WalkPolicy::Lazy {
                    let _ = crate::edit::list_pass::source::<()>(Err(error), self.walk.poisoned);
                }
                return Err(error);
            }
        };
        self.walk.bytes = tail;
        Ok((
            key,
            self.walk.meta.region(
                value,
                core::cell::Cell::from_mut(self.walk.poisoned),
                key_base.wrapping_add(K::SIZE as usize),
            ),
        ))
    }

    #[inline(always)]
    pub(crate) fn native_entry_back<K: crate::MapKey, V: Schema>(
        &mut self,
    ) -> Result<(K, Region<'_>)> {
        let key_len = K::SIZE as usize;
        let val_len = V::FIXED_SIZE.expect("fixed map schema") as usize;
        let stride = key_len + val_len;
        let remaining = core::mem::take(&mut self.walk.bytes);
        let split = remaining.len() - stride;
        let key_base = self.walk.meta.end.wrapping_sub(stride);
        let (head, entry) = remaining.split_at_mut(split);
        let (key_bytes, value) = entry.split_at_mut(key_len);
        let key = match K::decode_key(key_bytes) {
            Ok(key) => key,
            Err(error) => {
                let error = error.rebase(key_base.min(u32::MAX as usize) as u32);
                if self.walk.meta.lazy == WalkPolicy::Lazy {
                    let _ = crate::edit::list_pass::source::<()>(Err(error), self.walk.poisoned);
                }
                return Err(error);
            }
        };
        self.walk.bytes = head;
        self.walk.meta.end = key_base;
        Ok((
            key,
            self.walk.meta.region(
                value,
                core::cell::Cell::from_mut(self.walk.poisoned),
                key_base.wrapping_add(key_len),
            ),
        ))
    }
}

impl FixedWalk<'_> {
    #[inline(always)]
    pub(crate) fn child<T: Schema>(&mut self) -> Edit<'_> {
        let width = T::FIXED_SIZE.expect("fixed walk schema") as usize;
        let remaining = core::mem::take(&mut self.bytes);
        let base = self.meta.end.wrapping_sub(remaining.len());
        let (bytes, tail) = blubber_core::raw::split_fixed_slot(remaining, width);
        self.bytes = tail;
        Edit {
            mode: Mode::Region(self.meta.region(
                bytes,
                core::cell::Cell::from_mut(self.poisoned),
                base,
            )),
        }
    }

    #[inline(always)]
    pub(crate) fn child_back<T: Schema>(&mut self) -> Edit<'_> {
        let width = T::FIXED_SIZE.expect("fixed walk schema") as usize;
        let remaining = core::mem::take(&mut self.bytes);
        let split = remaining.len() - width;
        let base = self.meta.end.wrapping_sub(width);
        let (head, bytes) = remaining.split_at_mut(split);
        self.bytes = head;
        self.meta.end = base;
        Edit {
            mode: Mode::Region(self.meta.region(
                bytes,
                core::cell::Cell::from_mut(self.poisoned),
                base,
            )),
        }
    }
}

impl Region<'_> {
    #[inline(always)]
    fn check(&self) -> Result<()> {
        if self.poisoned.get() {
            return Err(ErrorKind::Poisoned.into());
        }
        self.error.map_or(Ok(()), Err)
    }

    #[inline(always)]
    fn view(&self) -> Result<View<'_>> {
        self.check()?;
        View::inherited(
            self.bytes,
            Layout::Flat {
                checked: self.layout,
            },
            self.base,
        )
    }

    #[inline(always)]
    fn reborrow(&mut self) -> Region<'_> {
        Region {
            bytes: self.bytes,
            poisoned: self.poisoned,
            layout: self.layout,
            base: self.base,
            used: self.used,
            storage_len: self.storage_len,
            policy: self.policy,
            error: self.error,
        }
    }

    fn variant_payload(
        mut self,
        base: u32,
        span: blubber_core::Span,
        child: CheckedLayout<'static>,
    ) -> Result<Self> {
        self.bytes = self
            .bytes
            .get_mut(span.start as usize..span.end as usize)
            .ok_or(ErrorKind::InvalidBoundary)?;
        self.base = base;
        self.layout = child;
        Ok(self)
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn field(mut self, declaration: u16) -> Self {
        if self.error.is_some() {
            return self;
        }
        let result = (|| {
            if self.layout.header(0) != 9 {
                return Err(ErrorKind::InvalidSchema.into());
            }
            let wire = self
                .layout
                .declaration_index(declaration)
                .ok_or(ErrorKind::IndexOutOfBounds)?;
            if wire >= self.layout.header(3) as usize {
                return Err(ErrorKind::InvalidSchema.into());
            }
            let offset = self.layout.field(wire, false).1;
            let child = self.layout.child(wire, false);
            let base = self
                .base
                .checked_add(offset)
                .ok_or(ErrorKind::ArithmeticOverflow)?;
            let end = offset
                .checked_add(child.header(1))
                .ok_or(ErrorKind::ArithmeticOverflow)?;
            if end as usize > self.bytes.len() {
                return Err(ErrorKind::InvalidBoundary.into());
            }
            Ok((offset, end, base, child))
        })();
        match result {
            Ok((offset, end, base, child)) => {
                self.bytes = &mut self.bytes[offset as usize..end as usize];
                self.base = base;
                self.layout = child;
            }
            Err(error) => self.error = Some(error),
        }
        self
    }

    // Generated fixed ordinals bypass declaration lookup. Check the hint
    // against the inherited certificate so foreign/manual projections retain
    // the ordinary selector's behavior and depth budget.
    #[inline(always)]
    fn field_fixed(mut self, declaration: u16, index: u16, offset: u32) -> Self {
        if self.error.is_some() {
            return self;
        }
        if self.layout.header(0) != 9 || index as u32 >= self.layout.header(3) {
            return self.field(declaration);
        }
        let (actual, position, child) = self.layout.field(index as usize, false);
        if actual != declaration || position != offset {
            return self.field(declaration);
        }
        let Some(base) = self.base.checked_add(offset) else {
            self.error = Some(ErrorKind::ArithmeticOverflow.into());
            return self;
        };
        let bytes = core::mem::take(&mut self.bytes);
        match blubber_core::raw::fixed_slot_region(bytes, offset, child.header(1)) {
            Ok(bytes) => Self {
                bytes,
                base,
                layout: child,
                ..self
            },
            Err(error) => {
                self.error = Some(error);
                self
            }
        }
    }
}

// Scalar projections need neither a descriptor nor account-frame metadata.
// Retaining only their exact loan also keeps callback arguments small on SBF.
// Account ownership must remain available in no-alloc builds.
#[allow(clippy::large_enum_variant)]
pub(crate) enum ScalarEdit<'a> {
    Account(AccountEdit<'a>),
    Region(ScalarRegion<'a>),
}

pub(crate) struct ScalarRegion<'a> {
    bytes: &'a mut [u8],
    poisoned: &'a core::cell::Cell<bool>,
    // Widen before addition; clamp only when an error needs its wire offset.
    // This equals u32::saturating_add without charging successful scalar reads.
    base: u64,
    error: Option<Error>,
}

pub(crate) fn write_fixed_tagged<S: Schema>(
    bytes: &mut [u8],
    poisoned: &core::cell::Cell<bool>,
    value: &S::Init<'_>,
) -> Result<()> {
    if S::FIXED_SIZE.map(|width| width as usize) != Some(bytes.len())
        || S::measure(value)? as usize != bytes.len()
    {
        return Err(ErrorKind::InvalidBoundary.into());
    }
    poisoned.set(true);
    S::encode(value, bytes);
    poisoned.set(false);
    Ok(())
}

impl ScalarRegion<'_> {
    #[inline(always)]
    fn check(&self) -> Result<()> {
        if self.poisoned.get() {
            return Err(ErrorKind::Poisoned.into());
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        Ok(())
    }

    #[inline(always)]
    fn reborrow(&mut self) -> ScalarRegion<'_> {
        ScalarRegion {
            bytes: self.bytes,
            poisoned: self.poisoned,
            base: self.base,
            error: self.error,
        }
    }

    #[inline(always)]
    fn set<T: Fixed>(&mut self, value: T) -> Result<()> {
        self.check()?;
        let bytes = &mut *self.bytes;
        let poison = self.poisoned;
        if bytes.len() != T::SIZE as usize {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        if T::__ENCODER_AUDITED {
            value.encode_into(bytes);
        } else {
            poison.set(true);
            value.encode_into(bytes);
            poison.set(false);
        }
        Ok(())
    }
}

#[inline(never)]
fn read_account_fixed<T: Fixed>(edit: &AccountEdit<'_>) -> Result<T> {
    edit.view()?.read_fixed::<T>()
}

// The width guard folds native decode errors before LLVM prices an ordinary
// closure. Pass only bytes/base so cursor loans can stay off the stack.
#[cold]
#[inline(never)]
fn read_scalar_region_slow<T: Fixed>(bytes: &[u8], base: u64) -> Result<T> {
    T::__decode_region(bytes).map_err(|error| error.rebase(base.min(u32::MAX as u64) as u32))
}

#[inline(never)]
fn set_account_fixed<T: Fixed>(edit: &mut AccountEdit<'_>, value: T) -> Result<()> {
    edit.set_fixed(&value)
        .unwrap_or_else(|| set_account_fixed_planned(edit, &value))
}

#[inline(never)]
fn set_account_fixed_planned<T: Fixed>(edit: &mut AccountEdit<'_>, value: &T) -> Result<()> {
    edit.replace_with(
        |_| Ok((T::SIZE, ())),
        |(), destination| (*value).encode_into(destination),
    )
}

impl ScalarEdit<'_> {
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> ScalarEdit<'_> {
        match self {
            Self::Account(edit) => ScalarEdit::Account(edit.reborrow()),
            Self::Region(region) => ScalarEdit::Region(region.reborrow()),
        }
    }

    #[inline(always)]
    pub(crate) fn read_fixed<T: Fixed>(&self) -> Result<T> {
        match self {
            Self::Account(edit) => read_account_fixed::<T>(edit),
            Self::Region(region) => {
                // Keep the Result<()> check out of callback expansion while
                // preserving poison-before-projection-error precedence.
                if region.poisoned.get() {
                    return Err(ErrorKind::Poisoned.into());
                }
                if let Some(error) = region.error {
                    return Err(error);
                }
                if region.bytes.len() != T::SIZE as usize {
                    // Preserve even handwritten decoders' behavior on a
                    // mismatched width, including their error and offset.
                    return read_scalar_region_slow::<T>(region.bytes, region.base);
                }
                T::__decode_region(region.bytes)
                    .map_err(|error| error.rebase(region.base.min(u32::MAX as u64) as u32))
            }
        }
    }

    #[inline(always)]
    pub(crate) fn as_bytes(&self, width: u32) -> Result<&[u8]> {
        match self {
            Self::Account(edit) => edit.borrow_fixed_bytes(width),
            Self::Region(region) => {
                region.check()?;
                if region.bytes.len() != width as usize {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                Ok(region.bytes)
            }
        }
    }

    #[inline(always)]
    pub(crate) fn as_bytes_mut(&mut self, width: u32) -> Result<&mut [u8]> {
        match self {
            Self::Account(edit) => edit.borrow_fixed_bytes_mut(width),
            Self::Region(region) => {
                region.check()?;
                if region.bytes.len() != width as usize {
                    return Err(ErrorKind::InvalidBoundary.into());
                }
                Ok(region.bytes)
            }
        }
    }

    #[inline(always)]
    pub(crate) fn set_fixed<T: Fixed>(&mut self, value: T) -> Result<()> {
        match self {
            // Inline the exact overwrite for register-sized inputs. Wide inputs
            // and planned replacements keep their separate SBF frames.
            Self::Account(edit) if core::mem::size_of::<T>() <= 8 => edit
                .set_fixed(&value)
                .unwrap_or_else(|| set_account_fixed_planned(edit, &value)),
            Self::Account(edit) => set_account_fixed(edit, value),
            Self::Region(region) => region.set(value),
        }
    }
}

impl<'a> Edit<'a> {
    #[inline(always)]
    pub(crate) fn initialize_measured<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
        measured: crate::edit::MeasuredInit<'_, S>,
    ) -> Result<Self> {
        AccountEdit::initialize_measured::<S>(store, discriminator, measured)
            .map(Self::from_account)
    }

    #[inline(always)]
    pub(crate) fn into_string(self) -> StringEdit<'a> {
        match self.mode {
            Mode::Indexed(loan) => StringEdit::Indexed(loan.unwrap()),
            mode => StringEdit::General(Self { mode }),
        }
    }
    #[inline(always)]
    pub(crate) fn from_indexed(loan: crate::edit::indexed_walk::IndexedLoan<'a>) -> Self {
        Self {
            mode: Mode::Indexed(Some(loan)),
        }
    }

    #[inline(always)]
    fn materialize(&mut self) {
        if matches!(self.mode, Mode::Indexed(_)) {
            self.materialize_indexed();
        }
    }

    #[inline(never)]
    fn materialize_indexed(&mut self) {
        if let Mode::Indexed(loan) = &mut self.mode {
            self.mode = Mode::Account(loan.take().expect("live indexed loan").into_account());
        }
    }

    #[inline(always)]
    fn with_account<R>(&mut self, f: impl FnOnce(&mut AccountEdit<'_>) -> Result<R>) -> Result<R> {
        if let Mode::Indexed(loan) = &mut self.mode {
            return loan.as_mut().expect("live indexed loan").with_account(f);
        }
        f(self.account()?)
    }
    #[inline(always)]
    pub(crate) fn from_region(region: Region<'a>) -> Self {
        Self {
            mode: Mode::Region(region),
        }
    }

    /// Opens an account with checked envelope and lazy domain validation.
    #[doc(hidden)]
    #[inline(always)]
    pub fn load_trusted<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
    ) -> Result<Self> {
        Ok(Self {
            mode: Mode::Account(AccountEdit::load_trusted::<S>(store, discriminator)?),
        })
    }

    /// Fully validates an account and recovers poison only on success.
    #[doc(hidden)]
    #[inline(always)]
    pub fn load<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
    ) -> Result<Self> {
        Ok(Self {
            mode: Mode::Account(AccountEdit::load::<S>(store, discriminator)?),
        })
    }

    /// Initializes a previously uninitialized account from a measured input.
    #[doc(hidden)]
    #[inline(always)]
    pub fn initialize<S: RootSchema>(
        store: &'a mut dyn WriteStorage,
        discriminator: [u8; 8],
        init: S::Init<'_>,
    ) -> Result<Self> {
        Ok(Self {
            mode: Mode::Account(AccountEdit::initialize::<S>(store, discriminator, init)?),
        })
    }

    #[inline(always)]
    pub(crate) fn fixed_child(self, span: blubber_core::Span, expected: u32) -> Result<Self> {
        match self.mode {
            Mode::Account(edit) => Ok(Self {
                mode: Mode::Region(edit.fixed_child(span, expected)?),
            }),
            Mode::Indexed(loan) => {
                Self::from_account(loan.unwrap().into_account()).fixed_child(span, expected)
            }
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }

    #[inline(always)]
    pub(crate) fn fixed_child_or(
        self,
        span: blubber_core::Span,
        expected: u32,
        fallback: impl FnOnce(Self) -> Self,
    ) -> Self {
        match self.mode {
            Mode::Account(edit) => {
                if edit.can_fixed_child(span, expected) {
                    Self {
                        mode: Mode::Region(
                            edit.fixed_child(span, expected)
                                .expect("prechecked fixed_child"),
                        ),
                    }
                } else {
                    fallback(Self {
                        mode: Mode::Account(edit),
                    })
                }
            }
            Mode::Indexed(loan) => {
                let Some(loan) = loan else {
                    return fallback(Self {
                        mode: Mode::Indexed(None),
                    });
                };
                let edit = loan.into_account();
                if edit.can_fixed_child(span, expected) {
                    Self {
                        mode: Mode::Region(
                            edit.fixed_child(span, expected)
                                .expect("prechecked fixed_child"),
                        ),
                    }
                } else {
                    fallback(Self {
                        mode: Mode::Account(edit),
                    })
                }
            }
            Mode::Region(region) => fallback(Self {
                mode: Mode::Region(region),
            }),
        }
    }

    #[inline(always)]
    pub(crate) fn is_tail(&self) -> bool {
        matches!(&self.mode, Mode::Account(edit) if edit.is_tail())
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn select_map_value_in_place(&mut self, index: u32) {
        let mode = core::mem::replace(&mut self.mode, Mode::Indexed(None));
        self.mode = Self { mode }.index(index).mode;
    }

    #[inline(always)]
    pub(crate) fn borrow_fixed_list(&mut self, width: u32) -> Result<FixedWalk<'_>> {
        self.account()?.borrow_fixed_list(width)
    }

    #[inline(always)]
    pub(crate) fn fixed_list(self, width: u32) -> Result<FixedWalk<'a>> {
        match self.mode {
            Mode::Account(edit) => edit.fixed_list(width),
            Mode::Indexed(loan) => loan.unwrap().into_account().fixed_list(width),
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }

    #[inline(always)]
    pub(crate) fn borrow_fixed_map<K: crate::MapKey>(
        &mut self,
        width: u32,
    ) -> Result<FixedMapWalk<'_>> {
        match &mut self.mode {
            Mode::Account(edit) => edit.reborrow().fixed_map::<K>(width),
            Mode::Indexed(loan) => loan
                .as_mut()
                .unwrap()
                .reborrow()
                .into_account()
                .fixed_map::<K>(width),
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }

    #[inline(always)]
    pub(crate) fn fixed_map<K: crate::MapKey>(self, width: u32) -> Result<FixedMapWalk<'a>> {
        self.into_account()?.fixed_map::<K>(width)
    }

    #[inline(always)]
    pub(crate) fn from_account(edit: AccountEdit<'a>) -> Self {
        Self {
            mode: Mode::Account(edit),
        }
    }

    #[inline(always)]
    pub(crate) fn into_account(self) -> Result<AccountEdit<'a>> {
        match self.mode {
            Mode::Account(edit) => Ok(edit),
            Mode::Indexed(loan) => Ok(loan.unwrap().into_account()),
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }

    /// Borrows the current exact selection and checks its domain on access.
    #[inline(always)]
    pub fn view(&self) -> Result<View<'_>> {
        match &self.mode {
            Mode::Account(edit) => edit.view(),
            Mode::Indexed(loan) => loan.as_ref().unwrap().view(),
            Mode::Region(region) => region.view(),
        }
    }

    #[inline(always)]
    pub(crate) fn read_view(&self) -> Result<View<'_>> {
        match &self.mode {
            Mode::Account(edit) => edit.read_view(),
            Mode::Indexed(loan) => loan.as_ref().unwrap().view(),
            Mode::Region(region) => region.view(),
        }
    }

    /// Lends this selection for a shorter exclusive lifetime.
    #[inline(always)]
    pub fn reborrow(&mut self) -> Edit<'_> {
        Edit {
            mode: match &mut self.mode {
                Mode::Account(edit) => Mode::Account(edit.reborrow()),
                Mode::Indexed(loan) => Mode::Indexed(Some(loan.as_mut().unwrap().reborrow())),
                Mode::Region(region) => Mode::Region(region.reborrow()),
            },
        }
    }

    /// Reborrows and projects a concrete generated field in one dispatch.
    ///
    /// `tail_prefix` is the certified fixed-prefix width when the parent has
    /// exactly one variable field; other parents pass `None`.
    /// Collection candidates retain this hint in the existing edit dispatch.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_reborrow_certified(
        &mut self,
        declaration: u16,
        offset: Option<u32>,
        selected: CheckedLayout<'static>,
        tail_prefix: Option<u32>,
    ) -> Edit<'_> {
        Edit {
            mode: match &mut self.mode {
                Mode::Account(edit) => {
                    #[cfg(not(feature = "max-depth-16"))]
                    if let (None, Some(prefix)) = (offset, tail_prefix) {
                        if matches!(selected.header(0), 5 | 7 | 8) {
                            return Edit {
                                mode: Mode::Account(edit.reborrow_tail_field(
                                    declaration,
                                    selected,
                                    prefix,
                                )),
                            };
                        }
                    }
                    let mut child = edit.reborrow();
                    child.field_certified_hint_mut(declaration, offset, selected, tail_prefix);
                    Mode::Account(child)
                }
                Mode::Indexed(loan) => {
                    let mut child = loan.as_mut().unwrap().reborrow().into_account();
                    child.field_certified_hint_mut(declaration, offset, selected, tail_prefix);
                    Mode::Account(child)
                }
                Mode::Region(region) => Mode::Region(region.reborrow().field(declaration)),
            },
        }
    }

    /// Reborrows and projects a generic generated field in one dispatch.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_reborrow_static(
        &mut self,
        declaration: u16,
        fixed: Option<(u16, u32)>,
        variable: u16,
    ) -> Edit<'_> {
        Edit {
            mode: match &mut self.mode {
                Mode::Account(edit) => {
                    let mut child = edit.reborrow();
                    child.field_static_mut(declaration, fixed, variable);
                    Mode::Account(child)
                }
                Mode::Indexed(loan) => {
                    let mut child = loan.as_mut().unwrap().reborrow().into_account();
                    child.field_static_mut(declaration, fixed, variable);
                    Mode::Account(child)
                }
                Mode::Region(region) => Mode::Region(match fixed {
                    Some((index, offset)) => {
                        region.reborrow().field_fixed(declaration, index, offset)
                    }
                    None => region.reborrow().field(declaration),
                }),
            },
        }
    }

    /// Reborrows a generated fixed field using its certified wire ordinal.
    ///
    /// Exact loans check the ordinal and offset against their inherited table
    /// and lend only that field. A mismatched hint uses declaration selection.
    /// Account selections retain their existing checked fixed-offset path.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_reborrow_fixed(
        &mut self,
        declaration: u16,
        index: u16,
        offset: u32,
        selected: CheckedLayout<'static>,
    ) -> Edit<'_> {
        Edit {
            mode: match &mut self.mode {
                Mode::Account(edit) => {
                    let mut child = edit.reborrow();
                    child.field_certified_hint_mut(declaration, Some(offset), selected, None);
                    Mode::Account(child)
                }
                Mode::Indexed(loan) => {
                    let loan = loan.as_mut().unwrap();
                    if let Some((start, end, child)) =
                        loan.check_fixed_field(declaration, index, offset)
                    {
                        Mode::Region(loan.lend_fixed_field(start, end, child))
                    } else {
                        let mut child = loan.reborrow().into_account();
                        child.field_certified_hint_mut(declaration, Some(offset), selected, None);
                        Mode::Account(child)
                    }
                }
                Mode::Region(region) => {
                    Mode::Region(region.reborrow().field_fixed(declaration, index, offset))
                }
            },
        }
    }

    /// Projects a declaration ordinal without decoding its value.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field(self, declaration: u16) -> Self {
        Self {
            mode: match self.mode {
                Mode::Account(edit) => Mode::Account(edit.field(declaration)),
                Mode::Indexed(loan) => {
                    Mode::Account(loan.unwrap().into_account().field(declaration))
                }
                Mode::Region(region) => Mode::Region(region.field(declaration)),
            },
        }
    }

    /// Projects a generated field using certified wire metadata.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_static(self, declaration: u16, fixed: Option<(u16, u32)>, variable: u16) -> Self {
        Self {
            mode: match self.mode {
                Mode::Account(edit) => {
                    Mode::Account(edit.field_static(declaration, fixed, variable))
                }
                Mode::Indexed(loan) => Mode::Account(loan.unwrap().into_account().field_static(
                    declaration,
                    fixed,
                    variable,
                )),
                Mode::Region(region) => Mode::Region(match fixed {
                    Some((index, offset)) => region.field_fixed(declaration, index, offset),
                    None => region.field(declaration),
                }),
            },
        }
    }

    /// Projects a concrete generated field with its certified child table.
    #[doc(hidden)]
    #[inline(always)]
    pub fn field_certified(
        self,
        declaration: u16,
        offset: Option<u32>,
        selected: CheckedLayout<'static>,
    ) -> Self {
        Self {
            mode: match self.mode {
                Mode::Account(edit) => {
                    Mode::Account(edit.field_certified(declaration, offset, selected))
                }
                Mode::Indexed(loan) => Mode::Account(loan.unwrap().into_account().field_certified(
                    declaration,
                    offset,
                    selected,
                )),
                Mode::Region(region) => Mode::Region(region.field(declaration)),
            },
        }
    }

    #[inline(always)]
    pub(crate) fn index(mut self, index: u32) -> Self {
        if let Mode::Account(edit) = &mut self.mode {
            edit.select_mut(blubber_core::raw::Step::Index(index));
            return self;
        }
        Self {
            mode: match self.mode {
                Mode::Account(edit) => Mode::Account(edit.index(index)),
                Mode::Indexed(loan) => Mode::Account(loan.unwrap().into_account().index(index)),
                Mode::Region(mut region) => {
                    region.error = Some(ErrorKind::InvalidSchema.into());
                    Mode::Region(region)
                }
            },
        }
    }

    #[inline(always)]
    pub(crate) fn set_exact_span(&mut self, span: blubber_core::Span) {
        if let Mode::Account(edit) = &mut self.mode {
            edit.set_exact_span(span);
        }
    }

    #[inline(always)]
    pub(crate) fn some(mut self) -> Self {
        if let Mode::Account(edit) = &mut self.mode {
            edit.select_mut(blubber_core::raw::Step::Variant(1));
            return self;
        }
        Self {
            mode: match self.mode {
                Mode::Account(edit) => Mode::Account(edit.some()),
                Mode::Indexed(loan) => Mode::Account(loan.unwrap().into_account().some()),
                Mode::Region(mut region) => {
                    region.error = Some(ErrorKind::InvalidSchema.into());
                    Mode::Region(region)
                }
            },
        }
    }

    #[inline(never)]
    pub(crate) fn select_variant_mut(&mut self, tag: u8) -> Result<Edit<'_>> {
        let (base, span, child, fixed) = self.select_source(|edit| {
            let view = edit.view()?;
            let (span, layout) = view.relative(blubber_core::project_enum_payload(
                view.bytes(),
                &view.layout(),
                tag,
            ))?;
            let Layout::Flat { checked: child } = layout else {
                return Err(ErrorKind::InvalidSchema.into());
            };
            let base = blubber_core::checked_add(view.base() as usize, span.start as usize)?;
            Ok((base as u32, span, child, view.enum_is_fixed()))
        })?;
        self.finish_variant_mut(tag, base, span, child, fixed)
    }

    #[inline(never)]
    pub(crate) fn active_variant_mut(
        &mut self,
    ) -> Result<(
        u8,
        u32,
        blubber_core::Span,
        Option<CheckedLayout<'static>>,
        bool,
    )> {
        self.select_source(|edit| {
            let view = edit.view()?;
            let part = view.enum_partition()?;
            let fixed = view.enum_is_fixed();
            let Some((span, payload)) = part.payload else {
                return Ok((
                    part.tag,
                    view.base(),
                    blubber_core::Span { start: 1, end: 1 },
                    None,
                    fixed,
                ));
            };
            let Layout::Flat { checked: child } = payload else {
                return Err(ErrorKind::InvalidSchema.into());
            };
            let base = blubber_core::checked_add(view.base() as usize, span.start as usize)?;
            Ok((part.tag, base as u32, span, Some(child), fixed))
        })
    }

    #[inline(always)]
    pub(crate) fn finish_variant_mut(
        &mut self,
        tag: u8,
        base: u32,
        span: blubber_core::Span,
        child: CheckedLayout<'static>,
        fixed: bool,
    ) -> Result<Edit<'_>> {
        self.reborrow()
            .into_variant_mut(tag, base, span, child, fixed)
    }

    #[inline(always)]
    pub(crate) fn into_variant_mut(
        self,
        tag: u8,
        base: u32,
        span: blubber_core::Span,
        child: CheckedLayout<'static>,
        fixed: bool,
    ) -> Result<Edit<'a>> {
        let mode = match self.mode {
            Mode::Region(region) => Mode::Region(region.variant_payload(base, span, child)?),
            Mode::Account(edit) => {
                if fixed {
                    Mode::Region(edit.exact_region(base, span.end - span.start, child)?)
                } else {
                    Mode::Account(edit.variant_child(tag, child)?)
                }
            }
            Mode::Indexed(loan) => {
                let edit = loan.ok_or(ErrorKind::InvalidPlan)?.into_account();
                if fixed {
                    Mode::Region(edit.exact_region(base, span.end - span.start, child)?)
                } else {
                    Mode::Account(edit.variant_child(tag, child)?)
                }
            }
        };
        Ok(Edit { mode })
    }

    #[inline(never)]
    pub(crate) fn set_tagged<S: Schema>(&mut self, value: &S::Init<'_>) -> Result<()> {
        match &mut self.mode {
            Mode::Account(edit) => edit.set_tagged::<S>(value),
            Mode::Indexed(loan) => loan
                .as_mut()
                .ok_or(ErrorKind::InvalidPlan)?
                .set_tagged::<S>(value),
            Mode::Region(region) => {
                region.check()?;
                write_fixed_tagged::<S>(region.bytes, region.poisoned, value)
            }
        }
    }

    #[inline(always)]
    pub(crate) fn check_index_path(&mut self, index: u32) -> Result<()> {
        match &mut self.mode {
            Mode::Account(edit) => edit.check_index_path(),
            _ => self.reborrow().index(index).check_path(),
        }
    }

    pub(crate) fn check_path(&self) -> Result<()> {
        match &self.mode {
            Mode::Account(edit) => edit.check_path(),
            Mode::Indexed(loan) => loan.as_ref().unwrap().check(),
            Mode::Region(region) => region.check(),
        }
    }

    #[inline(always)]
    pub(crate) fn into_scalar(self) -> ScalarEdit<'a> {
        match self.mode {
            Mode::Account(edit) => ScalarEdit::Account(edit),
            Mode::Indexed(loan) => ScalarEdit::Account(loan.unwrap().into_account()),
            Mode::Region(region) => ScalarEdit::Region(ScalarRegion {
                bytes: region.bytes,
                poisoned: region.poisoned,
                base: u64::from(region.base),
                error: region.error,
            }),
        }
    }

    #[inline(always)]
    pub(crate) fn is_lazy(&mut self) -> bool {
        self.materialize();
        match &self.mode {
            Mode::Account(edit) => edit.is_lazy(),
            Mode::Indexed(_) => unreachable!("materialized indexed loan"),
            Mode::Region(region) => region.policy == WalkPolicy::Lazy,
        }
    }

    #[inline(always)]
    pub(crate) fn check_open(&mut self) -> Result<()> {
        self.account()?.check_open()
    }

    #[inline(always)]
    pub(crate) fn grow_to(&mut self, required: usize) -> Result<()> {
        self.account()?.grow_to(required)
    }

    #[inline(always)]
    pub(crate) fn select_source<R>(
        &mut self,
        select: impl FnOnce(&Self) -> Result<R>,
    ) -> Result<R> {
        let result = select(self);
        result.map_err(|error| self.selection_error(error))
    }

    #[cold]
    #[inline(never)]
    fn selection_error(&mut self, error: Error) -> Error {
        match &mut self.mode {
            Mode::Account(edit) => edit.source_error(error),
            Mode::Indexed(loan) => loan.as_mut().unwrap().source_error(error),
            Mode::Region(region) => {
                let mut poisoned = region.poisoned.get();
                crate::edit::list_pass::poison_source_error(
                    region.policy == WalkPolicy::Lazy,
                    error,
                    &mut poisoned,
                );
                if poisoned {
                    region.poisoned.set(true);
                }
                error
            }
        }
    }

    #[inline(always)]
    fn account(&mut self) -> Result<&mut AccountEdit<'a>> {
        self.materialize();
        match &mut self.mode {
            Mode::Account(edit) => Ok(edit),
            Mode::Indexed(_) => unreachable!("materialized indexed loan"),
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }

    /// Returns the containing account's logical used length.
    pub fn used_len(&self) -> Result<u32> {
        match &self.mode {
            Mode::Account(edit) => edit.used_len(),
            Mode::Indexed(loan) => loan.as_ref().unwrap().used_len(),
            Mode::Region(region) => {
                region.check()?;
                Ok(region.used)
            }
        }
    }

    /// Returns the containing account's exposed physical length.
    pub fn storage_len(&self) -> Result<u32> {
        match &self.mode {
            Mode::Account(edit) => edit.storage_len(),
            Mode::Indexed(loan) => loan.as_ref().unwrap().storage_len(),
            Mode::Region(region) => {
                region.check()?;
                Ok(region.storage_len)
            }
        }
    }

    /// Validates the complete selected subtree without changing poison.
    pub fn validate(&self) -> Result<()> {
        self.view()?.validate()
    }

    pub(crate) fn verify(&self) -> Result<()> {
        match &self.mode {
            Mode::Account(edit) => edit.verify_root(),
            // Exact child loans deliberately carry no enclosing immutable slice.
            _ => Err(ErrorKind::InvalidBoundary.into()),
        }
    }

    /// Ensures physical room beyond the root's logical length.
    pub fn reserve(&mut self, additional: u32) -> Result<()> {
        self.account()?.reserve(additional)
    }

    /// Attempts or schedules physical compaction of the root account.
    #[inline(always)]
    pub fn shrink_to_fit(&mut self) -> Result<bool> {
        self.account()?.shrink_to_fit()
    }

    /// Consumes and completes an account root; child selections are rejected.
    #[inline(always)]
    pub fn commit(mut self) -> Result<CommitInfo> {
        self.commit_in_place()
    }

    #[inline(always)]
    pub(crate) fn commit_in_place(&mut self) -> Result<CommitInfo> {
        if let Mode::Account(edit) = &mut self.mode {
            return edit.commit();
        }
        self.commit_other()
    }

    #[cold]
    #[inline(never)]
    fn commit_other(&mut self) -> Result<CommitInfo> {
        match &mut self.mode {
            Mode::Account(_) => unreachable!("account edit dispatch"),
            Mode::Indexed(loan) => loan.take().unwrap().into_account().commit(),
            Mode::Region(region) => {
                region.check()?;
                Err(ErrorKind::InvalidSchema.into())
            }
        }
    }
}

#[inline(never)]
fn read_selected_string<'s>(edit: &'s Edit<'_>) -> Result<&'s str> {
    edit.view()?.read_str()
}

impl Edit<'_> {
    #[cfg(test)]
    pub(crate) fn replace_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<()> {
        if let Mode::Indexed(loan) = &mut self.mode {
            return loan
                .as_mut()
                .ok_or(ErrorKind::InvalidPlan)?
                .replace_with(measure, encode);
        }
        self.account()?.replace_with(measure, encode)
    }

    #[inline(always)]
    fn replace_source_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]),
    ) -> Result<()> {
        if let Mode::Indexed(loan) = &mut self.mode {
            return loan.as_mut().unwrap().replace_source_with(measure, encode);
        }
        self.account()?.replace_source_with(measure, encode)
    }

    #[inline(always)]
    pub(crate) fn try_replace_with<I>(
        &mut self,
        measure: impl FnOnce(View<'_>) -> Result<(u32, I)>,
        encode: impl FnOnce(I, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        self.with_account(|edit| edit.try_replace_with::<I>(measure, encode))
    }

    #[inline(always)]
    pub(crate) fn fill_fixed_list<T: Schema>(&mut self, value: &T::Init<'_>) -> Result<()> {
        self.with_account(
            #[inline(always)]
            |edit| edit.fill_fixed_list::<T>(value),
        )
    }

    #[inline(always)]
    pub(crate) fn rewrite_with<C: crate::rewrite::FillLayout, I>(
        &mut self,
        measure: impl FnOnce(
            View<'_>,
            bool,
        ) -> crate::edit::Preparation<(blubber_core::raw::RewritePlan, I)>,
        encode: impl FnOnce(I, &mut blubber_core::raw::RewriteStream<'_>) -> Result<()>,
    ) -> Result<()> {
        self.with_account(
            #[inline(always)]
            |edit| edit.rewrite_with::<C, _>(measure, encode),
        )
    }
    #[inline(always)]
    pub(crate) fn try_string(&mut self, input: &[u8]) -> Result<bool> {
        #[cfg(feature = "max-depth-16")]
        {
            if let Mode::Indexed(loan) = &mut self.mode {
                return loan.as_mut().unwrap().try_string(input);
            }
            self.account()?.try_string(input)
        }
        #[cfg(not(feature = "max-depth-16"))]
        match &mut self.mode {
            Mode::Account(edit) if edit.is_tail() => edit.try_string_inline(input),
            Mode::Account(edit) => edit.try_string(input),
            Mode::Indexed(loan) => loan.as_mut().unwrap().try_string(input),
            Mode::Region(_) => self.account()?.try_string(input),
        }
    }
    #[inline(always)]
    pub(crate) fn replace_bytes(&mut self, input: &[u8]) -> Result<()> {
        self.with_account(|edit| edit.replace_bytes(input))
    }
    #[inline(always)]
    pub(crate) fn try_fixed_map<K: crate::MapKey, T: Schema>(
        &mut self,
        key: &[u8],
        input: &T::Init<'_>,
    ) -> Result<bool> {
        self.account()?.try_fixed_map::<K, T>(key, input)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_upsert<K: crate::MapKey, V: Schema>(
        &mut self,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<Option<Option<V::Removed>>> {
        self.account()?
            .try_fixed_tail_map_upsert::<K, V>(key, input)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_entry_replace<K: crate::MapKey, V: Schema>(
        &mut self,
        index: u32,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<Option<V::Removed>> {
        self.account()?
            .try_fixed_tail_map_entry_replace::<K, V>(index, key, input)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_entry_insert<K: crate::MapKey, V: Schema>(
        &mut self,
        index: u32,
        key: &[u8],
        input: &V::Init<'_>,
    ) -> Result<bool> {
        self.account()?
            .try_fixed_tail_map_entry_insert::<K, V>(index, key, input)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_clear<K: crate::MapKey, V: Schema>(&mut self) -> Result<bool> {
        self.account()?.try_fixed_tail_map_clear::<K, V>()
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_fill<K: crate::MapKey, V: Schema>(
        &mut self,
        value: &V::Init<'_>,
    ) -> Result<bool> {
        self.account()?.try_fixed_tail_map_fill::<K, V>(value)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_pop_boundary<K: crate::MapKey, V: Schema>(
        &mut self,
        last: bool,
    ) -> Result<crate::edit::FixedTailPop<K, V::Removed>> {
        self.account()?
            .try_fixed_tail_map_pop_boundary::<K, V>(last)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_list_push<T: Schema>(
        &mut self,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        self.account()?.try_fixed_tail_list_push::<T>(input)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_list_bulk_insert<T: Schema>(
        &mut self,
        index: Option<usize>,
        values: &[T::Init<'_>],
    ) -> Result<bool> {
        self.account()?
            .try_fixed_tail_list_bulk_insert::<T>(index, values)
    }
    #[inline(always)]
    pub(crate) fn swap_remove_fixed_list<T: Schema>(&mut self, index: usize) -> Result<T::Removed> {
        self.account()?.swap_remove_fixed_list::<T>(index)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_remove_range<K: crate::MapKey, V: Schema>(
        &mut self,
        first: u32,
        last: u32,
    ) -> Result<bool> {
        self.account()?
            .try_fixed_tail_map_remove_range::<K, V>(first, last)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_pop_n<K: crate::MapKey, V: Schema>(
        &mut self,
        n: usize,
        last: bool,
    ) -> Result<Option<usize>> {
        self.account()?.try_fixed_tail_map_pop_n::<K, V>(n, last)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_extend_sorted<K: crate::MapKey, V: Schema>(
        &mut self,
        entries: &[(K, V::Init<'_>)],
    ) -> Result<Option<usize>> {
        self.account()?
            .try_fixed_tail_map_extend_sorted::<K, V>(entries)
    }
    #[inline(always)]
    pub(crate) fn try_fixed_tail_map_remove_sorted<K: crate::MapKey, V: Schema>(
        &mut self,
        keys: &[K],
    ) -> Result<Option<usize>> {
        self.account()?
            .try_fixed_tail_map_remove_sorted::<K, V>(keys)
    }
    #[inline(always)]
    pub(crate) fn try_tail<T: Schema>(
        &mut self,
        key: Option<&[u8]>,
        input: &T::Init<'_>,
    ) -> Result<bool> {
        self.account()?.try_tail::<T>(key, input)
    }
    #[inline(always)]
    pub(crate) fn try_clear_list(&mut self) -> Option<Result<()>> {
        self.materialize();
        match &mut self.mode {
            Mode::Account(edit) => edit.try_clear_list(),
            Mode::Region(_) => None,
            Mode::Indexed(_) => unreachable!("materialized indexed loan"),
        }
    }

    pub(crate) fn try_bulk_insert<T: Schema>(
        &mut self,
        index: Option<usize>,
        values: &[T::Init<'_>],
    ) -> Option<Result<()>> {
        self.materialize();
        match &mut self.mode {
            Mode::Account(edit) => edit.try_bulk_insert::<T>(index, values),
            Mode::Region(_) => None,
            Mode::Indexed(_) => unreachable!("materialized indexed loan"),
        }
    }

    #[inline(always)]
    pub(crate) fn list_edit<T: Schema, R>(
        &mut self,
        operation: ListRequest,
        input: Option<&T::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        let edit = self.account()?;
        if edit.is_tail() {
            edit.list_tail_edit::<T, R>(operation, input, read_removed)
        } else {
            edit.list_edit::<T, R>(operation, input, read_removed)
        }
    }
    #[inline(always)]
    #[cfg(feature = "alloc")]
    pub(crate) fn list_encoded<R>(
        &mut self,
        operation: ListRequest,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        self.account()?
            .owned_list_encoded::<R>(operation, measure, read_removed, encode)
    }
    #[inline(always)]
    pub(crate) fn map_edit<V: Schema, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        input: Option<&V::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        let edit = self.account()?;
        let is_tail = edit.is_tail();
        if V::FIXED_SIZE.is_some()
            && core::mem::size_of::<R>() <= 512
            && matches!(operation, blubber_core::raw::MapEdit::Remove)
            && input.is_none()
        {
            let mut read_removed = Some(read_removed);
            if is_tail {
                if let Some(result) = edit.try_tail_remove(0, Some(key), &mut read_removed)? {
                    return Ok(result);
                }
            }
            return edit
                .map_remove_planned::<V, R>(key, read_removed.expect("unused removal reader"));
        }
        if is_tail {
            edit.map_tail_edit::<V, R>(operation, key, input, read_removed)
        } else {
            edit.map_edit::<V, R>(operation, key, input, read_removed)
        }
    }
    #[inline(always)]
    pub(crate) fn map_entry<V: Schema, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: blubber_core::Search,
        input: Option<&V::Init<'_>>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
    ) -> Result<R> {
        self.account()?
            .map_entry::<V, R>(operation, key, hint, input, read_removed)
    }
    #[inline(always)]
    #[cfg(feature = "alloc")]
    pub(crate) fn map_encoded<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        self.account()?
            .dispatch_map_encoded::<R>(operation, key, measure, read_removed, encode)
    }
    #[inline(always)]
    pub(crate) fn list_remove_into(&mut self, index: usize, destination: &mut [u8]) -> Result<u32> {
        self.account()?.list_remove_into(index, destination)
    }
    #[inline(always)]
    pub(crate) fn map_remove_into(
        &mut self,
        key: &[u8],
        destination: &mut [u8],
    ) -> Result<Option<u32>> {
        self.account()?.map_remove_into(key, destination)
    }
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn retain_list<T: Schema>(
        &mut self,
        keep: impl FnMut(T::Read<'_>) -> Result<bool>,
    ) -> Result<usize> {
        self.account()?.retain_list::<T>(keep)
    }
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn retain_map<K: crate::MapKey, V: Schema>(
        &mut self,
        keep: impl FnMut(K, V::Read<'_>) -> Result<bool>,
    ) -> Result<usize> {
        self.account()?.retain_map::<K, V>(keep)
    }
}

#[cfg(all(test, feature = "derive"))]
impl Edit<'_> {
    pub(crate) fn replace_bytes_generic(&mut self, input: &[u8]) -> Result<()> {
        self.account()?.replace_bytes_generic(input)
    }
}
