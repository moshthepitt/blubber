//! Allocation failures injected at production `OwnedSchema::decode_owned` reservation boundaries.

extern crate std;

use super::*;
use crate::{Schema, Str, View};
use core::cell::Cell;

std::thread_local! {
    static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(super) fn allocation() -> Result<()> {
    REMAINING.with(|remaining| match remaining.get() {
        None => Ok(()),
        Some(0) => Err(ErrorKind::Allocation.into()),
        Some(count) => {
            remaining.set(Some(count - 1));
            Ok(())
        }
    })
}

struct FailAfter;
impl FailAfter {
    fn new(count: usize) -> Self {
        REMAINING.with(|remaining| {
            assert!(remaining.replace(Some(count)).is_none());
        });
        Self
    }
}
impl Drop for FailAfter {
    fn drop(&mut self) {
        REMAINING.with(|remaining| remaining.set(None));
    }
}

#[test]
fn nested_list_decode_reports_every_allocation_failure() {
    type Tree = List<List<Str>>;
    let first: &[&str] = &["a", "é"];
    let second: &[&str] = &["last"];
    let input: &[&[&str]] = &[first, second];
    let len = Tree::measure(&input).unwrap() as usize;
    let mut buf = alloc::vec![0u8; len];
    Tree::encode(&input, &mut buf);
    let view = View::new(&buf, Tree::LAYOUT, 0).unwrap();

    for count in 0..5 {
        let failure = FailAfter::new(count);
        assert_eq!(Tree::decode_owned(view), Err(ErrorKind::Allocation.into()));
        drop(failure);
    }
    let decoded = Tree::decode_owned(view).unwrap();
    assert_eq!(
        decoded,
        alloc::vec![alloc::vec!["a", "é"], alloc::vec!["last"]]
    );
}

#[test]
fn nested_map_decode_reports_every_allocation_failure() {
    type Values = Map<u8, Map<u16, Option<Str>>>;
    type NestedEntry<'a> = (u8, &'a [(u16, Option<&'a str>)]);
    let child: &[(u16, Option<&str>)] = &[(1, Some("a")), (256, Some("é"))];
    let input: &[NestedEntry<'_>] = &[(1, child)];
    let len = Values::measure(&input).unwrap() as usize;
    let mut buf = alloc::vec![0u8; len];
    Values::encode(&input, &mut buf);
    let view = View::new(&buf, Values::LAYOUT, 0).unwrap();

    for count in 0..4 {
        let failure = FailAfter::new(count);
        assert_eq!(
            Values::decode_owned(view),
            Err(ErrorKind::Allocation.into())
        );
        drop(failure);
    }
    let decoded = Values::decode_owned(view).unwrap();
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].0, 1);
    assert_eq!(decoded[0].1.len(), 2);
}
