//! Typed staging for checked list and map edits.
use super::*;

impl AccountEdit<'_> {
    // Owned codecs can return wide values. Keep staging outside their callers'
    // SBF frames while sharing the same lazy/checked policy dispatch.
    #[cfg(feature = "alloc")]
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn owned_list_encoded<R>(
        &mut self,
        operation: ListRequest,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        self.dispatch_list_encoded(operation, measure, read_removed, encode)
    }

    #[inline(always)]
    pub(crate) fn dispatch_list_encoded<R>(
        &mut self,
        operation: ListRequest,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        if self.checked_list_enabled() {
            let child = self.collection_child()?;
            self.execute_checked_list(
                operation,
                measure,
                #[inline(always)]
                |span, bytes| read_removed(removed_view(span, bytes, child)?),
                encode,
            )
        } else {
            self.list_encoded(operation, measure, read_removed, encode)
        }
    }

    #[inline(always)]
    pub(super) fn checked_list_enabled(&self) -> bool {
        self.lazy && self.selected.header(0) == 7 && !self.selected.child(0, true).is_fixed()
    }

    #[cfg_attr(
        all(
            target_os = "solana",
            any(
                not(target_feature = "static-syscalls"),
                not(feature = "alloc"),
                feature = "max-depth-16"
            )
        ),
        inline(never)
    )]
    #[cfg_attr(
        not(all(
            target_os = "solana",
            any(
                not(target_feature = "static-syscalls"),
                not(feature = "alloc"),
                feature = "max-depth-16"
            )
        )),
        inline(always)
    )]
    pub(super) fn execute_checked_list<R>(
        &mut self,
        operation: ListRequest,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            self.root_view()?;
            self.check_path()?;
        }
        self.clear_ingress();
        let mut stage = ListStage {
            removed: Err(ErrorKind::InvalidPlan.into()),
            encode: Some(encode),
        };
        let mut callbacks = (Some(measure), Some(read_removed));
        let mut detached = None;
        stage_checked_list(self, &operation, &mut callbacks, &mut stage, &mut detached)?;
        if let Some(plan) = detached.as_ref() {
            let encode = stage.encode.take().expect("one detached list encoder");
            self.apply_detached_list(plan, encode)?;
        }
        stage.removed
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn apply_detached_list(
        &mut self,
        plan: &blubber_core::raw::CheckedListPlan,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<()> {
        let required = plan.required_len() as usize;
        if let Err(error) = self.store.resize(required) {
            if !self.store.is_closed() {
                let access = self.store.edit_access();
                plan.check_detached_error(access.bytes, access.poisoned)?;
            }
            return Err(error);
        }
        let access = self.store.edit_access();
        if access.bytes.len() < required {
            return Err(ErrorKind::InvalidPlan.into());
        }
        *access.poisoned = true;
        let result = complete_list_pass(
            plan.begin(&mut access.bytes[..required], access.poisoned),
            access.poisoned,
            encode,
        );
        *access.poisoned = result.is_err();
        result
    }
}

impl AccountEdit<'_> {
    #[inline(always)]
    pub(crate) fn dispatch_map_encoded<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        if self.checked_map_enabled() {
            let child = self.collection_child()?;
            self.execute_checked_map::<false, _>(
                operation,
                key,
                None,
                measure,
                {
                    #[inline(always)]
                    |span, bytes| read_removed(removed_view(span, bytes, child)?)
                },
                encode,
            )
        } else if cfg!(feature = "max-depth-16") {
            // Deep plans already enter a separate frame in map_encoded.
            self.map_encoded(operation, key, measure, read_removed, encode)
        } else {
            self.strict_indexed_map_encoded(operation, key, None, measure, read_removed, encode)
        }
    }

    #[inline(always)]
    pub(super) fn dispatch_map_entry_encoded<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: blubber_core::Search,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        if self.checked_map_enabled() {
            let child = self.collection_child()?;
            self.execute_checked_map::<true, _>(
                operation,
                key,
                Some(hint),
                measure,
                {
                    #[inline(always)]
                    |span, bytes| read_removed(removed_view(span, bytes, child)?)
                },
                encode,
            )
        } else {
            self.strict_indexed_map_encoded(
                operation,
                key,
                Some(hint),
                measure,
                read_removed,
                encode,
            )
        }
    }

    #[cfg_attr(target_os = "solana", inline(never))]
    fn strict_indexed_map_encoded<R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: Option<blubber_core::Search>,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<View<'_>>) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        self.map_encoded_at(operation, key, hint, measure, read_removed, encode)
    }

    #[inline(always)]
    pub(super) fn checked_map_enabled(&self) -> bool {
        self.lazy && self.selected.header(0) == 8 && !self.selected.child(0, true).is_fixed()
    }

    #[cfg_attr(
        all(
            target_os = "solana",
            any(
                feature = "max-depth-16",
                all(target_feature = "static-syscalls", not(feature = "alloc"))
            )
        ),
        inline(never)
    )]
    #[cfg_attr(
        not(all(
            target_os = "solana",
            any(
                feature = "max-depth-16",
                all(target_feature = "static-syscalls", not(feature = "alloc"))
            )
        )),
        inline(always)
    )]
    pub(super) fn execute_checked_map<const ENTRY: bool, R>(
        &mut self,
        operation: blubber_core::raw::MapEdit,
        key: &[u8],
        hint: Option<blubber_core::Search>,
        measure: impl FnOnce() -> Result<u32>,
        read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
        encode: impl FnOnce(&mut [u8]),
    ) -> Result<R> {
        if self.path_error.is_some() {
            check_state(self.store, false)?;
            self.root_view()?;
            self.check_path()?;
        }
        self.clear_ingress();
        let mut stage = ListStage {
            removed: Err(ErrorKind::InvalidPlan.into()),
            encode: Some(encode),
        };
        let op = CheckedMapOp {
            operation,
            key,
            hint,
        };
        let mut callbacks = (Some(measure), Some(read_removed));
        let mut detached = None;
        stage_checked_map::<ENTRY, _, _, _, _>(
            self,
            &op,
            &mut callbacks,
            &mut stage,
            &mut detached,
        )?;
        if let Some(plan) = detached.as_ref() {
            let encode = stage.encode.take().expect("one detached map encoder");
            self.apply_detached_list(plan, encode)?;
        }
        stage.removed
    }
}

struct CheckedMapOp<'key> {
    operation: blubber_core::raw::MapEdit,
    key: &'key [u8],
    hint: Option<blubber_core::Search>,
}

#[cfg_attr(target_os = "solana", inline(never))]
fn stage_checked_map<
    'key,
    const ENTRY: bool,
    M: FnOnce() -> Result<u32>,
    F: FnOnce(Option<Span>, &[u8]) -> Result<R>,
    R,
    E: FnOnce(&mut [u8]),
>(
    edit: &mut AccountEdit<'_>,
    op: &CheckedMapOp<'key>,
    callbacks: &mut (Option<M>, Option<F>),
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'key>>,
) -> Result<()> {
    let access = edit.store.edit_access_open()?;
    let layout = Layout::Flat {
        checked: edit.layout,
    };
    let resolved = match blubber_core::raw::resolve_account_edit(
        access.bytes,
        edit.discriminator,
        edit.minimum,
        &layout,
        &edit.path,
    ) {
        Ok(resolved) => resolved,
        Err(error) => return source(Err(error), access.poisoned),
    };
    let input = callbacks.0.take().expect("one map measurement")()?;
    let read_removed = callbacks.1.take().expect("one map removal reader");
    let prepared = resolved.prepare_map_checked(
        op.operation,
        op.key,
        input,
        u32::MAX,
        op.hint,
        access.poisoned,
    );
    #[cfg(not(feature = "max-depth-16"))]
    let prepared = prepared?;
    let prepared = ListPreparation(prepared);
    let limits = (access.hard_limit, access.limit, access.limit_error);
    match (blubber_core::MAX_DEPTH, core::mem::size_of::<R>()) {
        (8, 0..=256) => finish_checked_map_small::<ENTRY, _, _>(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            access.preflight,
            access.poisoned,
            read_removed,
            stage,
            detached,
        ),
        _ => finish_checked_list(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            access.preflight,
            access.poisoned,
            read_removed,
            stage,
            detached,
        ),
    }
}

#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
fn finish_checked_map_small<'key, const ENTRY: bool, R, E: FnOnce(&mut [u8])>(
    prepared: ListPreparation<'_, 'key>,
    limits: (usize, usize, ErrorKind),
    #[cfg(feature = "pinocchio")] preflight: crate::storage::private::Preflight<'_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'key>>,
) -> Result<()> {
    // Exported values need a separate publication frame; unit Removed stays local.
    if core::mem::size_of::<R>() > 1 {
        return finish_checked_list(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            preflight,
            poisoned,
            read_removed,
            stage,
            detached,
        );
    }
    if ENTRY {
        return finish_checked_entry_map(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            preflight,
            poisoned,
            read_removed,
            stage,
            detached,
        );
    }
    finish_list_body::<false, _, _>(
        prepared,
        limits,
        #[cfg(feature = "pinocchio")]
        preflight,
        poisoned,
        read_removed,
        stage,
        detached,
    )
}

// Entry edits keep the search result live during plan preparation. Publish
// in a separate frame to leave room for outgoing calls in the staging frame.
#[cfg_attr(
    all(target_os = "solana", not(target_feature = "static-syscalls")),
    inline(never)
)]
#[cfg_attr(target_feature = "static-syscalls", inline(always))]
fn finish_checked_entry_map<'key, R, E: FnOnce(&mut [u8])>(
    prepared: ListPreparation<'_, 'key>,
    limits: (usize, usize, ErrorKind),
    #[cfg(feature = "pinocchio")] preflight: crate::storage::private::Preflight<'_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'key>>,
) -> Result<()> {
    finish_list_body::<false, _, _>(
        prepared,
        limits,
        #[cfg(feature = "pinocchio")]
        preflight,
        poisoned,
        read_removed,
        stage,
        detached,
    )
}

// At depth sixteen, the outlined finish consumes the Result in its own frame.
#[repr(transparent)]
struct ListPreparation<'a, 'key>(
    #[cfg(feature = "max-depth-16")] Result<blubber_core::raw::CheckedListPrepared<'a, 'key>>,
    #[cfg(not(feature = "max-depth-16"))] blubber_core::raw::CheckedListPrepared<'a, 'key>,
);

struct ListStage<R, E> {
    removed: Result<R>,
    encode: Option<E>,
}

#[inline(always)]
pub(crate) fn source<T>(result: Result<T>, poisoned: &mut bool) -> Result<T> {
    if let Err(error) = &result {
        // control: list-source-poison
        blubber_core::raw::mark_source_error(*error, poisoned);
    }
    result
}

#[cold]
#[inline(never)]
pub(crate) fn poison_source_error(lazy: bool, error: Error, poisoned: &mut bool) {
    if lazy {
        let _ = source::<()>(Err(error), poisoned);
    }
}

// Keep the original Result and borrow policy only on its error branch.
macro_rules! source_try {
    ($lazy:expr, $result:expr, $poisoned:expr $(,)?) => {
        $result.inspect_err(|error| {
            $crate::edit::list_pass::poison_source_error($lazy, *error, $poisoned);
        })?
    };
}
pub(crate) use source_try;

#[inline(always)]
pub(crate) fn source_at<T>(result: Result<T>, poisoned: &mut bool) -> Result<T> {
    if let Err(Error::Fault { offset, .. }) = &result {
        if *offset != Error::NO_OFFSET {
            return source(result, poisoned);
        }
    }
    result
}

#[cfg_attr(target_os = "solana", inline(never))]
fn stage_checked_list<
    M: FnOnce() -> Result<u32>,
    F: FnOnce(Option<Span>, &[u8]) -> Result<R>,
    R,
    E: FnOnce(&mut [u8]),
>(
    edit: &mut AccountEdit<'_>,
    operation: &ListRequest,
    callbacks: &mut (Option<M>, Option<F>),
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'static>>,
) -> Result<()> {
    let access = edit.store.edit_access_open()?;
    let layout = Layout::Flat {
        checked: edit.layout,
    };
    let resolved = source(
        blubber_core::raw::resolve_account_edit(
            access.bytes,
            edit.discriminator,
            edit.minimum,
            &layout,
            &edit.path,
        ),
        access.poisoned,
    )?;
    let count = source(
        blubber_core::read_u32(resolved.inspect_resolved(), resolved.selection().0.start),
        access.poisoned,
    )?;
    let prepared = if let ListRequest::RemoveRange(start, end) = *operation {
        if start > end || end > count {
            return Err(ErrorKind::IndexOutOfBounds.into());
        }
        let _ = callbacks.0.take().expect("one list measurement")()?;
        resolved.prepare_list_remove_range_checked(start, end, u32::MAX, access.poisoned)
    } else {
        let operation = (*operation).checked(count)?;
        let input = callbacks.0.take().expect("one list measurement")()?;
        resolved.prepare_list_checked(operation, input, u32::MAX, access.poisoned)
    };
    let read_removed = callbacks.1.take().expect("one list removal reader");
    #[cfg(not(feature = "max-depth-16"))]
    let prepared = prepared?;
    let prepared = ListPreparation(prepared);
    let limits = (access.hard_limit, access.limit, access.limit_error);
    // Small values at the default depth share the existing staging frame.
    // Wider values and deeper paths need separate decoding/movement frames.
    match (blubber_core::MAX_DEPTH, core::mem::size_of::<R>()) {
        (8, 0..=256) => finish_list_body::<false, _, _>(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            access.preflight,
            access.poisoned,
            read_removed,
            stage,
            detached,
        ),
        _ => finish_checked_list(
            prepared,
            limits,
            #[cfg(feature = "pinocchio")]
            access.preflight,
            access.poisoned,
            read_removed,
            stage,
            detached,
        ),
    }
}

#[cfg_attr(target_os = "solana", inline(never))]
fn finish_checked_list<'key, R, E: FnOnce(&mut [u8])>(
    prepared: ListPreparation<'_, 'key>,
    limits: (usize, usize, ErrorKind),
    #[cfg(feature = "pinocchio")] preflight: crate::storage::private::Preflight<'_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'key>>,
) -> Result<()> {
    finish_list_body::<true, _, _>(
        prepared,
        limits,
        #[cfg(feature = "pinocchio")]
        preflight,
        poisoned,
        read_removed,
        stage,
        detached,
    )
}

#[inline(always)]
fn finish_list_body<'key, const SPLIT: bool, R, E: FnOnce(&mut [u8])>(
    prepared: ListPreparation<'_, 'key>,
    (hard_limit, limit, limit_error): (usize, usize, ErrorKind),
    #[cfg(feature = "pinocchio")] preflight: crate::storage::private::Preflight<'_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
    detached: &mut Option<blubber_core::raw::CheckedListPlan<'key>>,
) -> Result<()> {
    #[cfg(feature = "max-depth-16")]
    let prepared = prepared.0?;
    #[cfg(not(feature = "max-depth-16"))]
    let prepared = prepared.0;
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
    if required > blubber_core::read_u32(prepared.inspect(), 8)? as usize {
        if let Err(error) = preflight.check(required) {
            prepared.check_before_error(poisoned)?;
            return Err(error);
        }
    }
    let removed = if SPLIT {
        read_list_removed(&prepared, poisoned, read_removed, stage)
    } else {
        read_list_removed_inline(&prepared, poisoned, read_removed, stage)
    };
    if let Err(error) = removed {
        prepared.check_before_error(poisoned)?;
        return Err(error);
    }
    if required > prepared.inspect().len() {
        *detached = Some(prepared.detach());
        return Ok(());
    }
    *poisoned = true;
    let encode = stage.encode.take().expect("one immediate list encoder");
    if SPLIT {
        execute_prepared_list(prepared, poisoned, encode)?;
    } else {
        complete_list_pass(prepared.begin_immediate(), poisoned, encode)?;
    }
    *poisoned = false;
    Ok(())
}

// Keep a wide decoded value out of the frame that owns the movement plan.
#[cfg_attr(target_os = "solana", inline(never))]
fn read_list_removed<R, E>(
    prepared: &blubber_core::raw::CheckedListPrepared<'_, '_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
) -> Result<()> {
    read_list_removed_inline(prepared, poisoned, read_removed, stage)
}

#[inline(always)]
fn read_list_removed_inline<R, E>(
    prepared: &blubber_core::raw::CheckedListPrepared<'_, '_>,
    poisoned: &mut bool,
    read_removed: impl FnOnce(Option<Span>, &[u8]) -> Result<R>,
    stage: &mut ListStage<R, E>,
) -> Result<()> {
    stage.removed = read_removed(prepared.removed(), prepared.inspect());
    source(
        stage.removed.as_ref().map(|_| ()).map_err(|error| *error),
        poisoned,
    )
}

#[cfg_attr(target_os = "solana", inline(never))]
fn execute_prepared_list(
    prepared: blubber_core::raw::CheckedListPrepared<'_, '_>,
    poisoned: &mut bool,
    encode: impl FnOnce(&mut [u8]),
) -> Result<()> {
    complete_list_pass(prepared.begin_immediate(), poisoned, encode)
}

// Consuming phase transitions stay in one publication frame.
#[cfg_attr(all(target_os = "solana", feature = "max-depth-16"), inline(never))]
#[cfg_attr(
    not(all(target_os = "solana", feature = "max-depth-16")),
    inline(always)
)]
fn complete_list_pass(
    apply: Result<blubber_core::raw::CheckedListReady<'_, '_>>,
    poisoned: &mut bool,
    encode: impl FnOnce(&mut [u8]),
) -> Result<()> {
    apply
        .and_then(|apply| apply.move_regions(poisoned))
        .and_then(|moved| {
            let mut apply = moved.destination();
            encode(apply.bytes());
            apply.finish()
        })
}
