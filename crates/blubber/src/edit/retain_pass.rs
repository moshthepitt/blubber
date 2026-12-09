//! In-place streaming `retain` / `try_retain` drivers over `blubber_core::raw::RetainSession`.

use super::*;

impl AccountEdit<'_> {
    /// Retains list elements matching `keep` in place and returns the removed count.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn retain_list<T: Schema>(
        &mut self,
        mut keep: impl FnMut(T::Read<'_>) -> Result<bool>,
    ) -> Result<usize> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            self.root_view()?;
            self.check_path()?;
        }
        let child = self.collection_child()?;
        self.ingress = None;
        self.fixed_offset.clear_exact();
        let lazy = self.lazy;
        let access = self.store.edit_access();
        let mut session = blubber_core::raw::prepare_retain(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
            lazy,
            access.poisoned,
        )?;
        while let Some(item) = session.peek(access.poisoned)? {
            let keep_item = {
                let bytes = session.inspect();
                let slice = &bytes[item.value.start as usize..item.value.end as usize];
                let view = match View::inherited(slice, child, item.value.start) {
                    Ok(view) => view,
                    Err(error) => {
                        list_pass::poison_source_error(lazy, error, access.poisoned);
                        return Err(error);
                    }
                };
                let value = match T::read(view) {
                    Ok(value) => value,
                    Err(error) => {
                        list_pass::poison_source_error(lazy, error, access.poisoned);
                        return Err(error);
                    }
                };
                keep(value)?
            };
            session.step(keep_item, access.poisoned)?;
        }
        let removed = session.finish(access.poisoned)?;
        Ok(removed as usize)
    }

    /// Retains map entries matching `keep` in place and returns the removed count.
    #[cfg_attr(target_os = "solana", inline(never))]
    pub(crate) fn retain_map<K: crate::MapKey, V: Schema>(
        &mut self,
        mut keep: impl FnMut(K, V::Read<'_>) -> Result<bool>,
    ) -> Result<usize> {
        check_state(self.store, false)?;
        if self.path_error.is_some() {
            self.root_view()?;
            self.check_path()?;
        }
        let child = self.collection_child()?;
        self.ingress = None;
        self.fixed_offset.clear_exact();
        let lazy = self.lazy;
        let access = self.store.edit_access();
        let mut session = blubber_core::raw::prepare_retain(
            access.bytes,
            self.discriminator,
            self.minimum,
            &Layout::Flat {
                checked: self.layout,
            },
            &self.path,
            lazy,
            access.poisoned,
        )?;
        while let Some(item) = session.peek(access.poisoned)? {
            let keep_item = {
                let bytes = session.inspect();
                let key_slice = &bytes[item.key.start as usize..item.key.end as usize];
                let key = match K::decode_key(key_slice) {
                    Ok(key) => key,
                    Err(error) => {
                        let error = error.rebase(item.key.start);
                        list_pass::poison_source_error(lazy, error, access.poisoned);
                        return Err(error);
                    }
                };
                let value_slice = &bytes[item.value.start as usize..item.value.end as usize];
                let view = match View::inherited(value_slice, child, item.value.start) {
                    Ok(view) => view,
                    Err(error) => {
                        list_pass::poison_source_error(lazy, error, access.poisoned);
                        return Err(error);
                    }
                };
                let value = match V::read(view) {
                    Ok(value) => value,
                    Err(error) => {
                        list_pass::poison_source_error(lazy, error, access.poisoned);
                        return Err(error);
                    }
                };
                keep(key, value)?
            };
            session.step(keep_item, access.poisoned)?;
        }
        let removed = session.finish(access.poisoned)?;
        Ok(removed as usize)
    }
}
