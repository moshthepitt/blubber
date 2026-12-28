//! Replay the Wire Format v2 differential validation and edit oracles in the host gate.
#![forbid(unsafe_code)]

#[test]
fn validation_seed_mutations() {
    for (_, seed) in blubber_fuzz_replay::validation_seeds() {
        for len in 0..=seed.len() {
            blubber_fuzz_replay::validate(&seed[..len]);
        }
        for index in 2..seed.len() {
            for replacement in [0, 1, 2, 127, 255] {
                let mut mutated = seed.clone();
                mutated[index] = replacement;
                blubber_fuzz_replay::validate(&mutated);
            }
        }
    }
    for bytes in [
        [0, 2, 1, 0x34].as_slice(),
        [0, 2, 255].as_slice(),
        [0, 2, 255, 7, 0xff].as_slice(),
        [0, 2].as_slice(),
    ] {
        blubber_fuzz_replay::validate(bytes);
    }
    let located = blubber::Error::Fault {
        kind: blubber::ErrorKind::InvalidUtf8,
        offset: 2,
    };
    assert_eq!(
        located.rebase(16),
        blubber::Error::Fault {
            kind: blubber::ErrorKind::InvalidUtf8,
            offset: 18,
        }
    );
    assert_eq!(
        located.rebase(u32::MAX - 2),
        blubber::Error::Fault {
            kind: blubber::ErrorKind::ArithmeticOverflow,
            offset: u32::MAX,
        }
    );
    let unlocated = blubber::Error::Fault {
        kind: blubber::ErrorKind::InvalidTag,
        offset: u32::MAX,
    };
    assert_eq!(unlocated.rebase(16), unlocated);
}

#[test]
fn edit_seed_histories() {
    for (_, seed) in blubber_fuzz_replay::edit_seeds() {
        blubber_fuzz_replay::edit(&seed);
    }
}
