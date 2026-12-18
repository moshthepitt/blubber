use crate::state::{Limits, MyAccountEdit, RecordInit};
use blubber::{Address, ErrorKind, Result};

/// Runs the complete read/edit tour after checking the stored authority.
///
/// Expects an account initialized from [`crate::state::seed`].
pub fn exercise(acct: &mut MyAccountEdit<'_>, actor: Address) -> Result<()> {
    if acct.authority() != actor {
        return Err(ErrorKind::Unauthorized.into());
    }

    assert_eq!(acct.note().as_str()?, "ready");
    {
        let records = acct.records().as_ref()?;
        let first = records.get(0)?.ok_or(ErrorKind::IndexOutOfBounds)?;
        assert_eq!(first.name()?, "one");
        for i in 0..records.len() {
            let rec = records.get(i)?.ok_or(ErrorKind::IndexOutOfBounds)?;
            let tags = rec.tags()?;
            for j in 0..tags.len() {
                assert!(tags.get(j)?.ok_or(ErrorKind::IndexOutOfBounds)? > 0);
            }
        }
    }
    {
        let balances = acct.balances().as_ref()?;
        for item in balances.iter() {
            let (key, amount): (Address, u64) = item?;
            let _ = (key, amount);
        }
    }

    acct.set_counter(1);
    acct.set_limits(Limits {
        enabled: true,
        limit: 200,
    })?;

    // docs:start nested-string-edit
    acct.records().at_mut(1)?.name()?.set("longer")?;
    // docs:end nested-string-edit
    acct.records().at_mut(1)?.tags()?.extend(&[4, 5])?;
    acct.records().push(RecordInit {
        name: "third",
        tags: &[5],
    })?;
    acct.records().insert(
        0,
        RecordInit {
            name: "front",
            tags: &[],
        },
    )?;
    acct.records().set(
        0,
        RecordInit {
            name: "replaced",
            tags: &[6],
        },
    )?;
    acct.records().remove(0)?;
    let _: Option<()> = acct.records().pop()?;

    {
        let mut record = acct.records().at_mut(1)?;
        record.name()?.append(" still here")?;
        let mut tags = record.tags()?;
        tags.insert_slice(0, &[99])?;
        tags.set(0, 98)?;
        assert_eq!(tags.remove(0)?, 98);
        tags.set(0, 7)?;
        tags.truncate(1)?;
        tags.clear()?;
    }

    assert!(acct.balances().insert(actor, 10)?);
    assert_eq!(acct.balances().get(&actor)?, Some(10));
    acct.balances().upsert(actor, 0, |x| {
        *x = 12;
        Ok(())
    })?;
    {
        let mut bal = acct.balances().fixed_mut()?;
        bal.get_mut(&actor)?.ok_or(ErrorKind::MissingKey)?.set(13);
    }
    acct.balances().for_each_mut(|_key, mut value| {
        let next = value
            .get()?
            .checked_add(1)
            .ok_or(ErrorKind::ArithmeticOverflow)?;
        value.set(next);
        Ok(())
    })?;
    assert_eq!(acct.balances().remove(&actor)?, Some(14));
    acct.balances().clear()?;

    assert!(acct.labels().insert(2, "two")?);
    assert!(!acct.labels().insert(2, "second")?);
    acct.labels().entry_or_insert(3, "three")?.set("THREE")?;
    acct.labels().at_mut(&2)?.append(" label")?;
    assert_eq!(acct.labels().remove(&2)?, Some(()));
    acct.labels().clear()?;

    let rec_len = acct.records().len()? as usize;
    for i in 0..rec_len {
        let mut record = acct.records().at_mut(i)?;
        record.name()?.set("grown during iteration")?;
        record.tags()?.push(8)?;
    }
    for i in 0..rec_len {
        acct.records().at_mut(i)?.name()?.set("visited")?;
    }

    acct.note().set("finished")?;
    acct.note().truncate(3)?; // Byte count; must be a UTF-8 boundary.
    acct.note().clear()?;
    acct.note().append("done")?;
    acct.attachment().extend(&[0xaa])?;
    acct.attachment().insert(0, 0xbb)?;
    acct.attachment().set(0, 0xcc)?;
    assert_eq!(acct.attachment().remove(0)?, 0xcc);
    assert_eq!(acct.attachment().pop()?, Some(0xaa));
    acct.attachment().truncate(0)?;
    acct.attachment().clear()?;
    acct.memo().set(Some("remember"))?;
    acct.memo().some_mut()?.set("remember this")?;
    acct.memo().set(None)?;
    assert_eq!(acct.memo().get()?, None);

    acct.note().set("grew after physical shrink")?;
    acct.records().truncate(1)?;
    acct.records().clear()?;
    acct.validate()?;
    Ok(())
}
