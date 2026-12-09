//! Tier 2 cross-language Format 1 codec parity vectors (`verification/codec-vectors.json`).

use blubber::{Address, Error, ErrorKind, FixedOption, List, Map, SliceStore, Str};
use serde_json::{json, Value};

#[blubber::schema(account, namespace = "vec:scalars")]
struct ScalarsAccount {
    u8_v: u8,
    u16_v: u16,
    u32_v: u32,
    u64_v: u64,
    u128_v: u128,
    i8_v: i8,
    i16_v: i16,
    i32_v: i32,
    i64_v: i64,
    i128_v: i128,
    flag: bool,
    f32_v: f32,
    f64_v: f64,
    addr: Address,
    raw4: [u8; 4],
}

#[blubber::schema(account, namespace = "vec:text_list_opt")]
struct TextListOptAccount {
    text: Str,
    bytes: List<u8>,
    nums: List<u16>,
    words: List<Str>,
    opt_str: Option<Str>,
    opt_u32: Option<u32>,
}

#[blubber::schema(account, namespace = "vec:maps")]
struct MapsAccount {
    m_u16: Map<u16, u32>,
    m_i16: Map<i16, Str>,
    m_i64: Map<i64, u8>,
    m_bool: Map<bool, Str>,
    m_raw: Map<[u8; 3], u16>,
    m_addr: Map<Address, u64>,
}

#[blubber::schema]
#[repr(u8)]
enum VarEnum {
    Unit = 0,
    OneTuple(u32) = 1,
    OneNamed { msg: Str } = 7,
    MultiNamed { a: u16, b: Str, c: bool } = 20,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
enum EqFixedEnum {
    A(u16) = 3,
    B { val: i16 } = 9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[blubber(padded)]
#[repr(u8)]
enum PadFixedEnum {
    Empty = 0,
    Flag(bool) = 1,
    Num(u32) = 5,
}

#[blubber::schema(account, namespace = "vec:enums_fopt")]
struct EnumsFixedOptAccount {
    var_e: VarEnum,
    eq_e: EqFixedEnum,
    pad_e: PadFixedEnum,
    fopt_u32: FixedOption<u32>,
    fopt_bool: FixedOption<bool>,
    fopt_nested: FixedOption<FixedOption<bool>>,
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use core::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Truncated => "Truncated",
        ErrorKind::Discriminator => "Discriminator",
        ErrorKind::UsedLength => "UsedLength",
        ErrorKind::ArithmeticOverflow => "ArithmeticOverflow",
        ErrorKind::InvalidBoundary => "InvalidBoundary",
        ErrorKind::InvalidBool => "InvalidBool",
        ErrorKind::InvalidUtf8 => "InvalidUtf8",
        ErrorKind::InvalidTag => "InvalidTag",
        ErrorKind::UnsortedKeys => "UnsortedKeys",
        ErrorKind::DuplicateKey => "DuplicateKey",
        ErrorKind::DepthExceeded => "DepthExceeded",
        ErrorKind::InvalidSchema => "InvalidSchema",
        ErrorKind::InvalidFloat => "InvalidFloat",
        ErrorKind::InvalidPadding => "InvalidPadding",
        other => panic!("unexpected error kind in codec vectors: {other:?}"),
    }
}

fn err_case(name: &str, schema: &str, bytes: &[u8], result: blubber::Result<()>) -> Value {
    let err = result.expect_err(name);
    let Error::Fault { kind, offset } = err else {
        panic!("{name}: expected Fault, got {err:?}");
    };
    let code = err.custom_code().unwrap();
    let offset_json = if offset == Error::NO_OFFSET {
        Value::Null
    } else {
        json!(offset)
    };
    json!({
        "name": name,
        "schema": schema,
        "bytes_hex": to_hex(bytes),
        "error_kind": kind_name(kind),
        "error_code": code,
        "offset": offset_json,
    })
}

fn init_scalars(init: ScalarsAccountInit, spare: usize) -> Vec<u8> {
    let used = ScalarsAccount::encoded_len_of(&init).unwrap() as usize;
    let mut buf = vec![0xa5u8; used + spare];
    buf[..8].fill(0);
    let mut store = SliceStore::new(&mut buf);
    ScalarsAccount::initialize(&mut store, init)
        .unwrap()
        .commit()
        .unwrap();
    ScalarsAccount::load(&buf).unwrap().validate().unwrap();
    buf
}

fn init_tlo(init: TextListOptAccountInit<'_>, spare: usize) -> Vec<u8> {
    let used = TextListOptAccount::encoded_len_of(&init).unwrap() as usize;
    let mut buf = vec![0xa5u8; used + spare];
    buf[..8].fill(0);
    let mut store = SliceStore::new(&mut buf);
    TextListOptAccount::initialize(&mut store, init)
        .unwrap()
        .commit()
        .unwrap();
    TextListOptAccount::load(&buf).unwrap().validate().unwrap();
    buf
}

fn init_maps(init: MapsAccountInit<'_>) -> Vec<u8> {
    let used = MapsAccount::encoded_len_of(&init).unwrap() as usize;
    let mut buf = vec![0u8; used];
    let mut store = SliceStore::new(&mut buf);
    MapsAccount::initialize(&mut store, init)
        .unwrap()
        .commit()
        .unwrap();
    MapsAccount::load(&buf).unwrap().validate().unwrap();
    buf
}

fn init_efo(init: EnumsFixedOptAccountInit<'_>) -> Vec<u8> {
    let used = EnumsFixedOptAccount::encoded_len_of(&init).unwrap() as usize;
    let mut buf = vec![0u8; used];
    let mut store = SliceStore::new(&mut buf);
    EnumsFixedOptAccount::initialize(&mut store, init)
        .unwrap()
        .commit()
        .unwrap();
    EnumsFixedOptAccount::load(&buf)
        .unwrap()
        .validate()
        .unwrap();
    buf
}

fn build_vectors() -> Value {
    let mut valid = Vec::new();
    let mut invalid = Vec::new();

    // --- 1. ScalarsAccount ---
    let addr1 = Address::new_from_array([0x11; 32]);
    let addr2 = Address::new_from_array([0x22; 32]);
    let s1_bytes = init_scalars(
        ScalarsAccountInit {
            u8_v: u8::MAX,
            u16_v: 0xBEEF,
            u32_v: 0xDEAD_BEEF,
            u64_v: u64::MAX,
            u128_v: u128::MAX,
            i8_v: i8::MIN,
            i16_v: i16::MIN,
            i32_v: i32::MIN,
            i64_v: i64::MIN,
            i128_v: i128::MIN,
            flag: true,
            f32_v: -0.0,
            f64_v: f64::from_bits(0x7ff8_0000_0000_0001), // canonicalized on encode
            addr: addr1,
            raw4: [0xde, 0xad, 0xbe, 0xef],
        },
        6,
    );
    valid.push(json!({
        "name": "scalars_extremes_and_spare",
        "schema": "scalars",
        "bytes_hex": to_hex(&s1_bytes),
        "used_len": s1_bytes.len() - 6,
        "expected": {
            "u8_v": 255,
            "u16_v": 48879,
            "u32_v": 3735928559u32,
            "u64_v": "18446744073709551615",
            "u128_v": "340282366920938463463374607431768211455",
            "i8_v": -128,
            "i16_v": -32768,
            "i32_v": -2147483648i32,
            "i64_v": "-9223372036854775808",
            "i128_v": "-170141183460469231731687303715884105728",
            "flag": true,
            "f32_v": "-0",
            "f64_v": "NaN",
            "addr_hex": to_hex(addr1.as_ref()),
            "raw4_hex": "deadbeef"
        }
    }));

    let s2_bytes = init_scalars(
        ScalarsAccountInit {
            u8_v: 0,
            u16_v: 0,
            u32_v: 0,
            u64_v: 0,
            u128_v: 0,
            i8_v: 127,
            i16_v: 32767,
            i32_v: i32::MAX,
            i64_v: i64::MAX,
            i128_v: i128::MAX,
            flag: false,
            f32_v: f32::INFINITY,
            f64_v: f64::NEG_INFINITY,
            addr: addr2,
            raw4: [0, 1, 2, 3],
        },
        0,
    );
    valid.push(json!({
        "name": "scalars_max_signed_infs",
        "schema": "scalars",
        "bytes_hex": to_hex(&s2_bytes),
        "used_len": s2_bytes.len(),
        "expected": {
            "u8_v": 0,
            "u16_v": 0,
            "u32_v": 0,
            "u64_v": "0",
            "u128_v": "0",
            "i8_v": 127,
            "i16_v": 32767,
            "i32_v": 2147483647,
            "i64_v": "9223372036854775807",
            "i128_v": "170141183460469231731687303715884105727",
            "flag": false,
            "f32_v": "Infinity",
            "f64_v": "-Infinity",
            "addr_hex": to_hex(addr2.as_ref()),
            "raw4_hex": "00010203"
        }
    }));

    let validate_scalars = |b: &[u8]| ScalarsAccount::load(b).and_then(|a| a.validate());
    invalid.push(err_case(
        "envelope_truncated",
        "scalars",
        &s2_bytes[..7],
        validate_scalars(&s2_bytes[..7]),
    ));
    {
        let mut b = s2_bytes.clone();
        b[0] ^= 1;
        invalid.push(err_case(
            "envelope_discriminator",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    {
        let mut b = s2_bytes.clone();
        b[8..12].copy_from_slice(&11u32.to_le_bytes());
        invalid.push(err_case(
            "envelope_used_len_lt_12",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    {
        let mut b = s2_bytes.clone();
        let too_small = ScalarsAccount::MIN_ACCOUNT_LEN - 1;
        b[8..12].copy_from_slice(&too_small.to_le_bytes());
        invalid.push(err_case(
            "envelope_used_len_under_min",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    {
        let mut b = s2_bytes.clone();
        let too_big = (b.len() + 1) as u32;
        b[8..12].copy_from_slice(&too_big.to_le_bytes());
        invalid.push(err_case(
            "envelope_used_len_gt_storage",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    // Offset of `flag` in ScalarsAccount: 12 + (1+2+4+8+16)*2 = 12 + 62 = 74
    {
        let mut b = s2_bytes.clone();
        b[74] = 2;
        invalid.push(err_case(
            "scalars_invalid_bool",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    // Offset of `f32_v`: 75; `f64_v`: 79
    {
        let mut b = s2_bytes.clone();
        b[75..79].copy_from_slice(&0x7fc0_0001u32.to_le_bytes());
        invalid.push(err_case(
            "scalars_noncanonical_f32_nan",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    {
        let mut b = s2_bytes.clone();
        b[75..79].copy_from_slice(&0xffc0_0000u32.to_le_bytes());
        invalid.push(err_case(
            "scalars_negative_f32_nan",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }
    {
        let mut b = s2_bytes.clone();
        b[79..87].copy_from_slice(&0x7ff8_0000_0000_0001u64.to_le_bytes());
        invalid.push(err_case(
            "scalars_noncanonical_f64_nan",
            "scalars",
            &b,
            validate_scalars(&b),
        ));
    }

    // --- 2. TextListOptAccount ---
    let tlo1 = init_tlo(
        TextListOptAccountInit {
            text: "\u{feff}a\0é🦀",
            bytes: &[0, 1, 255],
            nums: &[10, 65535],
            words: &["", "hi", "λ"],
            opt_str: Some("\u{feff}bom"),
            opt_u32: Some(42),
        },
        4,
    );
    valid.push(json!({
        "name": "tlo_bom_nul_utf8_and_lists",
        "schema": "text_list_opt",
        "bytes_hex": to_hex(&tlo1),
        "used_len": tlo1.len() - 4,
        "expected": {
            "text": "\u{feff}a\0é🦀",
            "bytes_hex": "0001ff",
            "nums": [10, 65535],
            "words": ["", "hi", "λ"],
            "opt_str": "\u{feff}bom",
            "opt_u32": 42
        }
    }));

    let tlo2 = init_tlo(
        TextListOptAccountInit {
            text: "",
            bytes: &[],
            nums: &[],
            words: &[],
            opt_str: None,
            opt_u32: None,
        },
        0,
    );
    valid.push(json!({
        "name": "tlo_empty_and_nones",
        "schema": "text_list_opt",
        "bytes_hex": to_hex(&tlo2),
        "used_len": tlo2.len(),
        "expected": {
            "text": "",
            "bytes_hex": "",
            "nums": [],
            "words": [],
            "opt_str": null,
            "opt_u32": null
        }
    }));

    let validate_tlo = |b: &[u8]| TextListOptAccount::load(b).and_then(|a| a.validate());
    // Text field starts at 12 + 5*4 = 32.
    {
        // "ok\xff!" (4 bytes)
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "okab",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: None,
            },
            0,
        );
        b[34] = 0xff;
        invalid.push(err_case(
            "tlo_invalid_utf8_mid",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // "a\xed\xa0\x80" (4 bytes) - UTF-16 surrogate
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "abcd",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: None,
            },
            0,
        );
        b[33..36].copy_from_slice(&[0xed, 0xa0, 0x80]);
        invalid.push(err_case(
            "tlo_invalid_utf8_surrogate",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // "\xc0\xaf" (2 bytes) - overlong
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "ab",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: None,
            },
            0,
        );
        b[32..34].copy_from_slice(&[0xc0, 0xaf]);
        invalid.push(err_case(
            "tlo_invalid_utf8_overlong",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // "é" (c3 a9) + truncated 4-byte sequence (f0 9f 98) = 5 bytes
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "abcde",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: None,
            },
            0,
        );
        b[32..37].copy_from_slice(&[0xc3, 0xa9, 0xf0, 0x9f, 0x98]);
        invalid.push(err_case(
            "tlo_invalid_utf8_truncated_4byte",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // opt_str tag = 2 in tlo2 (at byte 32 + 4 + 4 + 4 = 44)
        let mut b = tlo2.clone();
        b[44] = 2;
        invalid.push(err_case(
            "tlo_opt_invalid_tag",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // opt_str = None with trailing byte: bump end[4] by +1, shift opt_u32
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: Some("x"),
                opt_u32: None,
            },
            0,
        );
        b[44] = 0; // was Some("x") ([1, b'x']), now [0, b'x'] -> InvalidBoundary at 45
        invalid.push(err_case(
            "tlo_opt_none_trailing",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // opt_u32 = Some with only 2 bytes instead of 4
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: Some(7),
            },
            0,
        );
        let new_used = (b.len() - 2) as u32;
        b[8..12].copy_from_slice(&new_used.to_le_bytes());
        b.truncate(new_used as usize);
        invalid.push(err_case(
            "tlo_opt_fixed_short",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // opt_u32 = Some with 1 extra byte
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "",
                bytes: &[],
                nums: &[],
                words: &[],
                opt_str: None,
                opt_u32: Some(7),
            },
            0,
        );
        b.push(0);
        let new_used = b.len() as u32;
        b[8..12].copy_from_slice(&new_used.to_le_bytes());
        invalid.push(err_case(
            "tlo_opt_fixed_long",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // nums (fixed List<u16>) count = 2 when 0 payload bytes
        let mut b = tlo2.clone();
        b[36..40].copy_from_slice(&2u32.to_le_bytes());
        invalid.push(err_case(
            "tlo_list_fixed_truncated",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // words (var List<Str>) descending directory end: words starts after text(0) + bytes(4) + nums(4) = 40
        let mut b = init_tlo(
            TextListOptAccountInit {
                text: "",
                bytes: &[],
                nums: &[],
                words: &["ab", "cd", "ef"],
                opt_str: None,
                opt_u32: None,
            },
            0,
        );
        // words payload: count=3 at 40, end0=2 at 44, end1=4 at 48 -> corrupt end1 to 1
        b[48..52].copy_from_slice(&1u32.to_le_bytes());
        invalid.push(err_case(
            "tlo_list_var_descending_end",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }
    {
        // struct root variable directory descending: end[0] > end[1]
        let mut b = tlo2.clone();
        b[12..16].copy_from_slice(&5u32.to_le_bytes());
        invalid.push(err_case(
            "tlo_struct_dir_descending",
            "text_list_opt",
            &b,
            validate_tlo(&b),
        ));
    }

    // --- 3. MapsAccount ---
    let m1 = init_maps(MapsAccountInit {
        m_u16: &[(1, 100), (256, 200), (65535, 300)],
        m_i16: &[(-32768, "min"), (-1, "neg1"), (0, "zero"), (32767, "max")],
        m_i64: &[(i64::MIN, 1), (-1, 2), (0, 3), (i64::MAX, 4)],
        m_bool: &[(false, "f"), (true, "t")],
        m_raw: &[([0, 0, 1], 11), ([0, 1, 0], 22), ([255, 0, 0], 33)],
        m_addr: &[(addr1, 55), (addr2, 66)],
    });
    valid.push(json!({
        "name": "maps_all_key_domains",
        "schema": "maps",
        "bytes_hex": to_hex(&m1),
        "used_len": m1.len(),
        "expected": {
            "m_u16": [[1, 100], [256, 200], [65535, 300]],
            "m_i16": [[-32768, "min"], [-1, "neg1"], [0, "zero"], [32767, "max"]],
            "m_i64": [["-9223372036854775808", 1], ["-1", 2], ["0", 3], ["9223372036854775807", 4]],
            "m_bool": [[false, "f"], [true, "t"]],
            "m_raw": [["000001", 11], ["000100", 22], ["ff0000", 33]],
            "m_addr": [[to_hex(addr1.as_ref()), "55"], [to_hex(addr2.as_ref()), "66"]]
        }
    }));

    let m2 = init_maps(MapsAccountInit {
        m_u16: &[],
        m_i16: &[],
        m_i64: &[],
        m_bool: &[],
        m_raw: &[],
        m_addr: &[],
    });
    valid.push(json!({
        "name": "maps_all_empty",
        "schema": "maps",
        "bytes_hex": to_hex(&m2),
        "used_len": m2.len(),
        "expected": {
            "m_u16": [],
            "m_i16": [],
            "m_i64": [],
            "m_bool": [],
            "m_raw": [],
            "m_addr": []
        }
    }));

    let validate_maps = |b: &[u8]| MapsAccount::load(b).and_then(|a| a.validate());
    // m_u16 starts at 12 + 5*4 = 32; entries at 36 (stride 6: 2B BE key + 4B val)
    {
        let mut b = m1.clone();
        // Swap key0 and key1 in m_u16 -> UnsortedKeys at 36 + 6 = 42
        let k0 = [b[36], b[37]];
        let k1 = [b[42], b[43]];
        b[36..38].copy_from_slice(&k1);
        b[42..44].copy_from_slice(&k0);
        invalid.push(err_case("maps_unsorted_u16", "maps", &b, validate_maps(&b)));
    }
    {
        let mut b = m1.clone();
        // Duplicate key0 into key1 in m_u16 -> DuplicateKey at 42
        let k0 = [b[36], b[37]];
        b[42..44].copy_from_slice(&k0);
        invalid.push(err_case(
            "maps_duplicate_u16",
            "maps",
            &b,
            validate_maps(&b),
        ));
    }
    {
        // Invalid bool key byte 2 in m_bool
        let mut b = init_maps(MapsAccountInit {
            m_u16: &[],
            m_i16: &[],
            m_i64: &[],
            m_bool: &[(false, "f"), (true, "t")],
            m_raw: &[],
            m_addr: &[],
        });
        // m_bool starts at 32 + 4 + 4 + 4 = 44; entry 1 key at 44 + 4 + 5 = 53
        b[53] = 2;
        invalid.push(err_case(
            "maps_invalid_bool_key",
            "maps",
            &b,
            validate_maps(&b),
        ));
    }
    {
        // Variable map terminal end != payload_len
        let mut b = init_maps(MapsAccountInit {
            m_u16: &[],
            m_i16: &[(1, "ab")],
            m_i64: &[],
            m_bool: &[],
            m_raw: &[],
            m_addr: &[],
        });
        // m_i16 starts at 32 + 4 = 36; count=1 at 36, key at 40..42, end0=2 at 42..46 -> set to 1
        b[42..46].copy_from_slice(&1u32.to_le_bytes());
        invalid.push(err_case(
            "maps_var_terminal_end_mismatch",
            "maps",
            &b,
            validate_maps(&b),
        ));
    }

    // --- 4. EnumsFixedOptAccount ---
    // Fixed prefix offsets (after 12B envelope):
    // eq_e (3B) @ 12..15
    // pad_e (5B) @ 15..20
    // fopt_u32 (5B) @ 20..25
    // fopt_bool (2B) @ 25..27
    // fopt_nested (3B) @ 27..30
    // var_e (single variable field -> 0 dir words) @ 30..used_len
    let efo1 = init_efo(EnumsFixedOptAccountInit {
        var_e: VarEnumInit::Unit,
        eq_e: EqFixedEnum::A(10),
        pad_e: PadFixedEnum::Empty,
        fopt_u32: FixedOption::none(),
        fopt_bool: FixedOption::none(),
        fopt_nested: FixedOption::none(),
    });
    valid.push(json!({
        "name": "efo_unit_and_nones",
        "schema": "enums_fopt",
        "bytes_hex": to_hex(&efo1),
        "used_len": efo1.len(),
        "expected": {
            "var_e": { "__kind": "Unit" },
            "eq_e": { "__kind": "A", "value": 10 },
            "pad_e": { "__kind": "Empty" },
            "fopt_u32": null,
            "fopt_bool": null,
            "fopt_nested": { "__option": "None" }
        }
    }));

    let efo2 = init_efo(EnumsFixedOptAccountInit {
        var_e: VarEnumInit::OneNamed { msg: "hi" },
        eq_e: EqFixedEnum::B { val: -5 },
        pad_e: PadFixedEnum::Flag(true),
        fopt_u32: FixedOption::some(99),
        fopt_bool: FixedOption::some(false),
        fopt_nested: FixedOption::some(FixedOption::none()),
    });
    valid.push(json!({
        "name": "efo_named1_and_somes",
        "schema": "enums_fopt",
        "bytes_hex": to_hex(&efo2),
        "used_len": efo2.len(),
        "expected": {
            "var_e": { "__kind": "OneNamed", "msg": "hi" },
            "eq_e": { "__kind": "B", "val": -5 },
            "pad_e": { "__kind": "Flag", "value": true },
            "fopt_u32": 99,
            "fopt_bool": false,
            "fopt_nested": { "__option": "Some", "value": { "__option": "None" } }
        }
    }));

    let efo3 = init_efo(EnumsFixedOptAccountInit {
        var_e: VarEnumInit::MultiNamed {
            a: 7,
            b: "yo",
            c: true,
        },
        eq_e: EqFixedEnum::A(65535),
        pad_e: PadFixedEnum::Num(0x1122_3344),
        fopt_u32: FixedOption::some(0),
        fopt_bool: FixedOption::some(true),
        fopt_nested: FixedOption::some(FixedOption::some(true)),
    });
    valid.push(json!({
        "name": "efo_multi_and_max",
        "schema": "enums_fopt",
        "bytes_hex": to_hex(&efo3),
        "used_len": efo3.len(),
        "expected": {
            "var_e": { "__kind": "MultiNamed", "a": 7, "b": "yo", "c": true },
            "eq_e": { "__kind": "A", "value": 65535 },
            "pad_e": { "__kind": "Num", "value": 287454020u32 },
            "fopt_u32": 0,
            "fopt_bool": true,
            "fopt_nested": { "__option": "Some", "value": { "__option": "Some", "value": true } }
        }
    }));

    let efo4 = init_efo(EnumsFixedOptAccountInit {
        var_e: VarEnumInit::OneTuple(123_456),
        eq_e: EqFixedEnum::B { val: 0 },
        pad_e: PadFixedEnum::Flag(false),
        fopt_u32: FixedOption::none(),
        fopt_bool: FixedOption::some(false),
        fopt_nested: FixedOption::none(),
    });
    valid.push(json!({
        "name": "efo_tuple",
        "schema": "enums_fopt",
        "bytes_hex": to_hex(&efo4),
        "used_len": efo4.len(),
        "expected": {
            "var_e": { "__kind": "OneTuple", "value": 123456 },
            "eq_e": { "__kind": "B", "val": 0 },
            "pad_e": { "__kind": "Flag", "value": false },
            "fopt_u32": null,
            "fopt_bool": false,
            "fopt_nested": { "__option": "None" }
        }
    }));

    let validate_efo = |b: &[u8]| EnumsFixedOptAccount::load(b).and_then(|a| a.validate());
    {
        let mut b = efo1.clone();
        b[30] = 99;
        invalid.push(err_case(
            "efo_var_enum_invalid_tag",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo1.clone();
        b.push(0);
        let u = b.len() as u32;
        b[8..12].copy_from_slice(&u.to_le_bytes());
        invalid.push(err_case(
            "efo_var_enum_unit_trailing",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo1.clone();
        b[12] = 4;
        invalid.push(err_case(
            "efo_eq_enum_invalid_tag",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo1.clone();
        b[18] = 0x77; // pad_e Empty @ 15..20 -> byte 18 nonzero
        invalid.push(err_case(
            "efo_pad_enum_unit_bad_pad",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        // Active child precedence over trailing zero padding!
        let mut b = efo2.clone();
        b[16] = 2; // invalid bool payload
        b[19] = 0xff; // invalid trailing pad
        invalid.push(err_case(
            "efo_pad_enum_flag_child_before_pad",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo2.clone();
        b[17] = 0xaa; // pad_e Flag(true) @ 15..20 -> pad starts at 17
        invalid.push(err_case(
            "efo_pad_enum_flag_bad_pad",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo1.clone();
        b[20] = 2; // fopt_u32 tag @ 20
        invalid.push(err_case(
            "efo_fopt_bad_tag",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo1.clone();
        b[23] = 9; // fopt_u32 None @ 20..25 -> pad byte 23 nonzero
        invalid.push(err_case(
            "efo_fopt_none_bad_pad",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo2.clone();
        b[26] = 2; // fopt_bool Some @ 25..27 -> bool byte 26 invalid
        invalid.push(err_case(
            "efo_fopt_some_bad_bool",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }
    {
        let mut b = efo2.clone();
        b[29] = 1; // fopt_nested Some(None) @ 27..30 -> inner None pad byte 29 nonzero
        invalid.push(err_case(
            "efo_fopt_nested_bad_pad",
            "enums_fopt",
            &b,
            validate_efo(&b),
        ));
    }

    json!({
        "format_version": 1,
        "schemas": {
            "scalars": {
                "namespace": ScalarsAccount::NAMESPACE,
                "discriminator_hex": to_hex(&ScalarsAccount::DISCRIMINATOR),
                "min_account_len": ScalarsAccount::MIN_ACCOUNT_LEN,
            },
            "text_list_opt": {
                "namespace": TextListOptAccount::NAMESPACE,
                "discriminator_hex": to_hex(&TextListOptAccount::DISCRIMINATOR),
                "min_account_len": TextListOptAccount::MIN_ACCOUNT_LEN,
            },
            "maps": {
                "namespace": MapsAccount::NAMESPACE,
                "discriminator_hex": to_hex(&MapsAccount::DISCRIMINATOR),
                "min_account_len": MapsAccount::MIN_ACCOUNT_LEN,
            },
            "enums_fopt": {
                "namespace": EnumsFixedOptAccount::NAMESPACE,
                "discriminator_hex": to_hex(&EnumsFixedOptAccount::DISCRIMINATOR),
                "min_account_len": EnumsFixedOptAccount::MIN_ACCOUNT_LEN,
            }
        },
        "valid": valid,
        "invalid": invalid,
    })
}

#[test]
fn codec_vectors_match_checked_in_fixture() {
    let generated = build_vectors();
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../verification/codec-vectors.json");
    if std::env::var_os("BLUBBER_UPDATE_CODEC_VECTORS").is_some() {
        let pretty = format!("{}\n", serde_json::to_string_pretty(&generated).unwrap());
        std::fs::write(&fixture_path, pretty).unwrap();
    }
    let committed: Value =
        serde_json::from_str(&std::fs::read_to_string(&fixture_path).unwrap()).unwrap();
    assert_eq!(
        generated, committed,
        "verification/codec-vectors.json drifted from production blubber; regenerate with BLUBBER_UPDATE_CODEC_VECTORS=1"
    );
}
