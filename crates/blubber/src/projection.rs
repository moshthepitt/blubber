//! Schema-bound authority for downstream generated editors.

use core::marker::PhantomData;

use crate::{AccountSchema, CommitInfo, Edit, Result, Schema, View, WriteStorage};

/// An exclusive selection bound to its schema and enclosing storage loan.
///
/// Only root admission and matching typed child selection create this value.
/// There is no conversion from an untyped raw edit or caller-supplied layout.
pub struct Projection<'a, S: Schema> {
    pub(crate) edit: Edit<'a>,
    marker: PhantomData<fn() -> S>,
}

/// Generated declaration-to-wire mapping for one field of its owning schema.
/// Handwritten schema implementations must uphold the same codec contract.
pub trait ProjectField<const INDEX: u16>: Schema {
    /// Exact schema declared for this field.
    type Field: Schema;
    /// Fixed wire ordinal and packed offset, or a variable field.
    const FIXED: Option<(u16, u32)>;
    /// Variable wire ordinal.
    const VARIABLE: u16;
    /// Generic schemas use declaration traversal without concrete table hints.
    const GENERIC: bool = false;
    /// Concrete certified parent table; generic schemas use checked traversal.
    const PARENT: Option<blubber_core::CheckedLayout<'static>> = None;
}

/// Active variant coordinates admitted in a single view pass for `variant_mut()`.
///
/// Owns the exclusive reborrowed edit so the admitted coordinates cannot outlive,
/// be forged across, or be finished on a different projection or mismatched tag.
#[doc(hidden)]
pub struct ActiveVariant<'a, S: Schema> {
    edit: Edit<'a>,
    tag: u8,
    base: u32,
    span: blubber_core::Span,
    child: Option<blubber_core::CheckedLayout<'static>>,
    fixed: bool,
    marker: PhantomData<fn() -> S>,
}

impl<'a, S: Schema> ActiveVariant<'a, S> {
    /// Returns the admitted wire tag byte.
    #[inline(always)]
    pub const fn tag(&self) -> u8 {
        self.tag
    }

    /// Consumes this admitted handle and projects the matching payload variant.
    #[inline(always)]
    pub fn finish<const TAG: u8>(
        self,
    ) -> Result<Projection<'a, <S as ProjectVariant<TAG>>::Payload>>
    where
        S: ProjectVariant<TAG>,
    {
        if self.tag != TAG {
            return Err(crate::ErrorKind::WrongVariant.into());
        }
        let child = self.child.ok_or(crate::ErrorKind::InvalidSchema)?;
        self.edit
            .into_variant_mut(TAG, self.base, self.span, child, self.fixed)
            .map(Projection::new)
    }
}

/// Schema of a payload variant at its declared wire tag.
pub trait ProjectVariant<const TAG: u8>: Schema {
    /// Exact schema declared for this variant's payload.
    type Payload: Schema;
}

impl<'a, S: Schema> Projection<'a, S> {
    #[inline(always)]
    pub(crate) fn new(edit: Edit<'a>) -> Self {
        Self {
            edit,
            marker: PhantomData,
        }
    }

    /// Reborrows this exact schema selection.
    #[inline(always)]
    pub fn reborrow(&mut self) -> Projection<'_, S> {
        Projection::new(self.edit.reborrow())
    }

    /// Selects the schema and coordinates declared for a generated field.
    #[inline(always)]
    pub fn field<const INDEX: u16>(&mut self) -> Projection<'_, <S as ProjectField<INDEX>>::Field>
    where
        S: ProjectField<INDEX>,
    {
        const {
            assert!(
                S::__PROJECT_FIELDS,
                "schema does not grant field projections"
            );
            assert!(S::__HEADER[0] == 9, "field projection requires a struct");
            assert!(
                (INDEX as usize) < S::__HEADER[3] as usize + S::__HEADER[4] as usize,
                "field ordinal is outside schema"
            );
        }
        let fixed = const { S::FIXED };
        let variable = const { S::VARIABLE };
        let edit = if S::GENERIC {
            self.edit.reborrow().field(INDEX)
        } else if let Some(parent) = const { S::PARENT } {
            let (index, is_variable) = match fixed {
                Some((index, _)) => (index, false),
                None => (variable, true),
            };
            let selected = parent.child(index as usize, is_variable);
            match fixed {
                Some((index, offset)) => self
                    .edit
                    .field_reborrow_fixed(INDEX, index, offset, selected),
                None => self.edit.field_reborrow_certified(
                    INDEX,
                    None,
                    selected,
                    if parent.header(4) == 1 {
                        Some(parent.header(1))
                    } else {
                        None
                    },
                ),
            }
        } else {
            self.edit.field_reborrow_static(INDEX, fixed, variable)
        };
        Projection::new(edit)
    }

    /// Borrows the payload of the expected variant after admitting its tag and extent.
    pub fn select_variant_mut<const TAG: u8>(
        &mut self,
    ) -> Result<Projection<'_, <S as ProjectVariant<TAG>>::Payload>>
    where
        S: ProjectVariant<TAG>,
    {
        self.edit.select_variant_mut(TAG).map(Projection::new)
    }

    /// Admits the active tag and payload span once for fused `variant_mut()` dispatch.
    #[doc(hidden)]
    #[inline(always)]
    pub fn __active_variant_mut(&mut self) -> Result<ActiveVariant<'_, S>> {
        let (tag, base, span, child, fixed) = self.edit.active_variant_mut()?;
        Ok(ActiveVariant {
            edit: self.edit.reborrow(),
            tag,
            base,
            span,
            child,
            fixed,
            marker: PhantomData,
        })
    }

    /// Returns the admitted enum tag without changing poison.
    pub fn variant_tag(&self) -> Result<u8> {
        Ok(self.view()?.enum_partition()?.tag)
    }

    /// Admits the current tag for mutable variant dispatch.
    pub fn variant_tag_mut(&mut self) -> Result<u8> {
        self.edit
            .select_source(|edit| Ok(edit.view()?.enum_partition()?.tag))
    }

    /// Tests the admitted enum tag without changing poison.
    pub fn is_variant<const TAG: u8>(&self) -> Result<bool> {
        Ok(self.variant_tag()? == TAG)
    }

    /// Replaces the complete tag and payload of a schema enum.
    pub fn set_tagged(&mut self, value: &S::Init<'_>) -> Result<()> {
        const {
            assert!(S::__HEADER[0] == 11, "tagged projection requires an enum");
        }
        self.edit.set_tagged::<S>(value)
    }

    /// Borrows the selected region for checked reading.
    #[inline(always)]
    pub fn view(&self) -> Result<View<'_>> {
        self.edit.view()
    }
    /// Validates the selected subtree.
    pub fn validate(&self) -> Result<()> {
        self.edit.validate()
    }
    /// Returns the enclosing account's logical length.
    pub fn used_len(&self) -> Result<u32> {
        self.edit.used_len()
    }
    /// Returns the enclosing backend's exposed length.
    pub fn storage_len(&self) -> Result<u32> {
        self.edit.storage_len()
    }
    /// Reserves room relative to the checked enclosing used length.
    pub fn reserve(&mut self, additional: u32) -> Result<()> {
        self.edit.reserve(additional)
    }
    /// Requests compaction to the enclosing used length.
    #[inline(always)]
    pub fn shrink_to_fit(&mut self) -> Result<bool> {
        self.edit.shrink_to_fit()
    }
    /// Completes the enclosing session with its checked used length.
    #[inline(always)]
    pub fn commit(mut self) -> Result<CommitInfo> {
        self.__commit()
    }

    #[doc(hidden)]
    #[inline(always)]
    pub fn __commit(&mut self) -> Result<CommitInfo> {
        self.edit.commit_in_place()
    }
}

impl<'a, S: AccountSchema> Projection<'a, S> {
    /// Scans the enclosing account root without clearing poison or minting evidence.
    pub fn verify(&self) -> Result<()> {
        self.edit.verify()
    }

    /// Opens an authenticated SDK root lazily, or fully validates a host root.
    ///
    /// SDK callers guarantee initialization or checked migration for this schema
    /// followed only by approved writers. Touched checks do not certify global
    /// map order or disjoint directories. Use `load_checked` for untrusted contents.
    /// `verify-on-load` also scans authenticated roots, without recovering poison.
    #[inline(always)]
    pub fn load(store: &'a mut dyn WriteStorage) -> Result<Self> {
        let backend = store.__backend(crate::storage::WRITER);
        if backend.authenticated() {
            Edit::load_trusted::<S>(backend, S::DISCRIMINATOR).map(Self::new)
        } else {
            Edit::load::<S>(backend, S::DISCRIMINATOR).map(Self::new)
        }
    }
    /// Always scans the complete root, recovering poison only after success.
    #[inline(always)]
    pub fn load_checked(store: &'a mut dyn WriteStorage) -> Result<Self> {
        Edit::load::<S>(store.__backend(crate::storage::WRITER), S::DISCRIMINATOR).map(Self::new)
    }
    /// Opens a root under the explicit valid-current-schema caller obligation.
    #[inline(always)]
    pub fn load_trusted(store: &'a mut dyn WriteStorage) -> Result<Self> {
        Edit::load_trusted::<S>(store.__backend(crate::storage::WRITER), S::DISCRIMINATOR)
            .map(Self::new)
    }
    /// Encodes an owned measurement token using this account's schema identity.
    #[inline(always)]
    pub fn initialize_measured(
        store: &'a mut dyn WriteStorage,
        measured: crate::__private::MeasuredInit<'_, S>,
    ) -> Result<Self> {
        Edit::initialize_measured::<S>(
            store.__backend(crate::storage::WRITER),
            S::DISCRIMINATOR,
            measured,
        )
        .map(Self::new)
    }

    /// Encodes a matching borrowed initializer and publishes its envelope last.
    #[inline(always)]
    pub fn initialize(store: &'a mut dyn WriteStorage, init: S::Init<'_>) -> Result<Self> {
        Edit::initialize::<S>(
            store.__backend(crate::storage::WRITER),
            S::DISCRIMINATOR,
            init,
        )
        .map(Self::new)
    }
}
