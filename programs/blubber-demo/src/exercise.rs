use crate::state::{Limits, MemberId, MyAccountMut, RecordInit, StatusInit};
use blubber::{Address, ErrorKind, FixedOption, Result};

#[inline(never)]
fn exercise_lists(acct: &mut MyAccountMut<'_>) -> Result<()> {
    {
        let mut records = acct.records();
        {
            let mut rec1 = records.rb().at_mut(1)?;
            rec1.rb().name()?.set("longer")?;
            rec1.rb().tags()?.extend(&[4, 5])?;
        }
        records.push(RecordInit {
            name: "third",
            tags: &[5],
        })?;
        records.set(
            0,
            RecordInit {
                name: "replaced",
                tags: &[6],
            },
        )?;
        records.remove(0)?;
        {
            let mut rec0 = records.rb().at_mut(0)?;
            rec0.rb().name()?.append(" ok")?;
            let mut tags = rec0.rb().tags()?;
            tags.set(0, 7)?;
            tags.truncate(1)?;
            tags.clear()?;
        }
        records.clear()?;
    }

    {
        let mut log = acct.log();
        log.push("step1")?;
        log.push("step2")?;
        log.set(0, "genesis")?;
        log.remove(1)?;
        for entry in log.iter()? {
            let _ = entry?;
        }
        log.clear()?;
    }
    Ok(())
}

#[inline(never)]
fn exercise_maps_sets(acct: &mut MyAccountMut<'_>, actor: Address) -> Result<()> {
    {
        let mut bal = acct.balances();
        bal.insert(&actor, 10)?;
        let _ = bal.upsert(&actor, 12)?;
        {
            let mut entry = bal.rb().at_mut(&actor)?;
            let next = entry
                .get()
                .checked_add(2)
                .ok_or(ErrorKind::ArithmeticOverflow)?;
            entry.set(next);
        }
        if bal.get(&actor)? != Some(14) {
            return Err(ErrorKind::InvalidBoundary.into());
        }
        let _ = bal.remove(&actor)?;
        bal.clear()?;
    }
    {
        let mut labels = acct.labels();
        labels.upsert("k2", "two")?;
        labels.rb().at_mut("k2")?.set("two-edited")?;
        if labels.get("k2")? != Some("two-edited") {
            return Err(ErrorKind::MissingKey.into());
        }
        let _ = labels.remove("k1")?;
        labels.clear()?;
    }
    {
        let mut members = acct.members();
        let _ = members.insert(&MemberId(2))?;
        if !members.contains(&MemberId(2))? {
            return Err(ErrorKind::MissingKey.into());
        }
        let _ = members.remove(&MemberId(1))?;
        members.clear()?;
    }
    {
        let mut tags = acct.tags();
        let _ = tags.insert("beta")?;
        if !tags.contains("beta")? {
            return Err(ErrorKind::MissingKey.into());
        }
        let _ = tags.remove("alpha")?;
        tags.clear()?;
    }
    Ok(())
}

#[inline(never)]
fn exercise_text_and_enum(acct: &mut MyAccountMut<'_>) -> Result<()> {
    {
        let mut note = acct.note();
        note.set("finished")?;
        note.truncate(3)?;
        note.clear()?;
        note.append("done")?;
    }
    {
        let mut memo = acct.memo();
        memo.set_some("remember")?;
        if let Some(mut inner) = memo.rb().some_mut()? {
            inner.set("remember this")?;
        }
        memo.set_none()?;
    }
    {
        let mut status = acct.status();
        status.set(StatusInit::Active {
            score: 10,
            memo: "live",
        })?;
        if let Some(mut active) = status.rb().as_active_mut()? {
            active.set_score(99);
            active.rb().memo()?.set("updated")?;
        }
    }
    acct.note().set("grew after physical shrink")?;
    Ok(())
}

/// Runs the complete Blubber read/edit tour after checking the stored authority.
///
/// Expects an account initialized from [`crate::state::seed`].
pub fn exercise(acct: &mut MyAccountMut<'_>, actor: Address) -> Result<()> {
    if acct.authority() != actor {
        return Err(ErrorKind::Unauthorized.into());
    }
    if acct.read_note()? != "ready" {
        return Err(ErrorKind::InvalidBoundary.into());
    }

    acct.set_counter(1);
    acct.set_limits(Limits {
        enabled: true,
        limit: 200,
    });
    acct.set_opt_code(FixedOption::some(77));

    exercise_lists(acct)?;
    exercise_maps_sets(acct, actor)?;
    exercise_text_and_enum(acct)?;
    Ok(())
}
