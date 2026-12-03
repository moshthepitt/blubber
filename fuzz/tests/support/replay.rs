#[test]
fn validation_seed_mutations() {
    for (_, seed) in blubber_fuzz::validation_seeds() {
        for len in 0..=seed.len() {
            blubber_fuzz::validate(&seed[..len]);
        }
        for index in 2..seed.len() {
            for replacement in [0, 1, 2, 127, 255] {
                let mut mutated = seed.clone();
                mutated[index] = replacement;
                blubber_fuzz::validate(&mutated);
            }
        }
    }
    for bytes in [
        [0, 2, 1, 0x34].as_slice(),
        [0, 2, 255].as_slice(),
        [0, 2, 255, 7, 0xff].as_slice(),
        [0, 2].as_slice(),
    ] {
        blubber_fuzz::validate(bytes);
    }
    // Literal spec-derived rebase expectations: ordinary offset, exact u32::MAX sentinel,
    // and already-unlocated fault preservation.
    let located = blubber::Error::Fault {
        kind: blubber::ErrorKind::InvalidUtf8,
        offset: 2,
    };
    assert_eq!(
        located.rebase(12),
        blubber::Error::Fault {
            kind: blubber::ErrorKind::InvalidUtf8,
            offset: 14,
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
    assert_eq!(unlocated.rebase(12), unlocated);
}

#[test]
fn edit_seed_histories() {
    for (_, seed) in blubber_fuzz::edit_seeds() {
        blubber_fuzz::edit(&seed);
    }
}

#[test]
fn committed_corpus() {
    let root = corpus_root();
    for target in ["validate", "edit"] {
        for entry in std::fs::read_dir(root.join(target)).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            match target {
                "validate" => blubber_fuzz::validate(&bytes),
                _ => blubber_fuzz::edit(&bytes),
            }
        }
    }
}
