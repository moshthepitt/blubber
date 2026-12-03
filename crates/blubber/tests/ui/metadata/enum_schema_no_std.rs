#![no_std]
#![forbid(unsafe_code)]
#![deny(warnings, missing_docs)]
//! Enum schemas with a renamed dependency and no default features.

/// Message with direct and packed payloads.
#[wire::schema]
#[repr(u8)]
pub enum Message {
    /// No payload.
    Empty = 0,
    /// Direct exact string.
    Text(wire::Str) = 0xff,
    /// Lazy packed fields.
    Pair { first: wire::Str, r#type: wire::List<u8> } = 7,
}

/// Native one-byte enum.
#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum Mode {
    /// Default mode.
    Basic = 0,
    /// Alternate mode.
    Extended = 5,
}

/// Native byte pair.
#[derive(Clone, Copy, wire::Fixed)]
#[repr(u8)]
pub enum Pair {
    /// Named fields.
    Named {
        /// First byte.
        first: u8,
        /// Second byte.
        second: u8,
    } = 5,
    /// Array payload.
    Bytes([u8; 2]) = 2,
}

/// Fixed codec alone supplies the inline read and init types.
#[wire::schema]
#[repr(u8)]
pub enum Wrapped {
    /// Native value without a Debug implementation.
    Native(Pair) = 0,
}

/// Concrete root combining enum schemas.
#[wire::schema(account)]
pub struct State {
    pub message: Message,
    pub mode: Mode,
    pub values: wire::List<Pair>,
    pub wrapped: Option<Wrapped>,
}

/// Reads and edits the selected value.
pub fn change(state: &mut StateMut<'_>) -> wire::Result<()> {
    let mut value = state.message_mut();
    match value.variant_mut()? {
        MessageVariantMut::Empty => value.set(MessageInit::Text("first"))?,
        MessageVariantMut::Text(mut text) => text.push_str(" next")?,
        MessageVariantMut::Pair(mut pair) => pair.type_mut().push(3)?,
    }
    state.mode_mut().set(Mode::Extended)
}

/// Reads the enum without loading a sibling.
pub fn first(state: StateRef<'_>) -> wire::Result<Option<&str>> {
    match state.try_message()? {
        MessageRef::Empty => Ok(None),
        MessageRef::Text(text) => Ok(Some(text)),
        MessageRef::Pair(pair) => pair.try_first().map(Some),
    }
}
