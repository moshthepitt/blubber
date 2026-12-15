//! Model, property, 256-variant, and legacy-fixture verification for enums.

use blubber::identity::account_identity;
#[cfg(feature = "alloc")]
use blubber::OwnedSchema;
use blubber::{
    Entry, Error, ErrorKind, Fixed, Kind, List, Map, Result, Schema, SliceStore, Str, View,
    WriteStorage,
};
use blubber_core::{certify, validate, Layout, MAX_DEPTH};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[blubber::schema]
#[repr(u8)]
pub enum OrderState {
    Idle = 0,
    Queued(u64) = 1,
    Filled { note: Str, fills: List<u64> } = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum Side {
    Bid(u16) = 3,
    Ask { price: u16 } = 9,
}

#[blubber::schema(account, namespace = "qa:order-book")]
pub struct OrderBook {
    pub counter: u64,
    pub side: Side,
    pub state: OrderState,
    pub orders: Map<u8, OrderState>,
    pub history: List<OrderState>,
    pub fixed_list: List<Side>,
    pub fixed_map: Map<u8, Side>,
    pub optional: Option<OrderState>,
    pub sibling: Str,
}

#[blubber::schema]
#[repr(u8)]
pub enum SparseSchema {
    Zero = 0,
    One(u8) = 1,
    Mid = 127,
    High(u16) = 128,
    NearMax { label: Str } = 254,
    Max = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum SparseFixed {
    Zero(bool) = 0,
    Mid(bool) = 127,
    Max { flag: bool } = 255,
}

#[blubber::schema(account, namespace = "qa:sparse-account")]
pub struct SparseAccount {
    pub fixed: SparseFixed,
    pub variable: SparseSchema,
    pub sibling: Str,
}

#[blubber::schema]
#[repr(u8)]
pub enum SameWidthFixed {
    Ask(u16) = 3,
    Bid(u16) = 9,
}

#[blubber::schema]
#[repr(u8)]
pub enum SameWidthText {
    Alpha { body: Str } = 1,
    Beta { body: Str } = 2,
}

#[blubber::schema(account, namespace = "qa:same-width")]
pub struct SameWidthAccount {
    pub fixed_enum: SameWidthFixed,
    pub text_enum: SameWidthText,
    pub by_key: Map<u8, SameWidthText>,
    pub tail: Str,
}

#[blubber::schema]
#[repr(u8)]
pub enum UnitSchema {
    Idle = 0,
    Ready = 127,
    Closed = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum UnitFixed {
    Idle = 0,
    Ready = 127,
    Closed = 255,
}

#[blubber::schema(account, namespace = "qa:unit-same-ns")]
pub struct UnitSchemaAccount {
    pub state: UnitSchema,
}

#[blubber::schema(account, namespace = "qa:unit-same-ns")]
pub struct UnitFixedAccount {
    pub state: UnitFixed,
}

#[blubber::schema(account, namespace = "qa:map-growth")]
pub struct MapGrowthAccount {
    pub counter: u64,
    pub orders: Map<u8, OrderState>,
    pub sibling: Str,
}

#[blubber::schema]
#[repr(u8)]
pub enum Full256Schema {
    V0 = 0,
    V1(u16) = 1,
    V2 { text: Str } = 2,
    V3 = 3,
    V4 = 4,
    V5 = 5,
    V6 = 6,
    V7 = 7,
    V8 = 8,
    V9 = 9,
    V10 = 10,
    V11 = 11,
    V12 = 12,
    V13 = 13,
    V14 = 14,
    V15 = 15,
    V16 = 16,
    V17 = 17,
    V18 = 18,
    V19 = 19,
    V20 = 20,
    V21 = 21,
    V22 = 22,
    V23 = 23,
    V24 = 24,
    V25 = 25,
    V26 = 26,
    V27 = 27,
    V28 = 28,
    V29 = 29,
    V30 = 30,
    V31 = 31,
    V32 = 32,
    V33 = 33,
    V34 = 34,
    V35 = 35,
    V36 = 36,
    V37 = 37,
    V38 = 38,
    V39 = 39,
    V40 = 40,
    V41 = 41,
    V42 = 42,
    V43 = 43,
    V44 = 44,
    V45 = 45,
    V46 = 46,
    V47 = 47,
    V48 = 48,
    V49 = 49,
    V50 = 50,
    V51 = 51,
    V52 = 52,
    V53 = 53,
    V54 = 54,
    V55 = 55,
    V56 = 56,
    V57 = 57,
    V58 = 58,
    V59 = 59,
    V60 = 60,
    V61 = 61,
    V62 = 62,
    V63 = 63,
    V64 = 64,
    V65 = 65,
    V66 = 66,
    V67 = 67,
    V68 = 68,
    V69 = 69,
    V70 = 70,
    V71 = 71,
    V72 = 72,
    V73 = 73,
    V74 = 74,
    V75 = 75,
    V76 = 76,
    V77 = 77,
    V78 = 78,
    V79 = 79,
    V80 = 80,
    V81 = 81,
    V82 = 82,
    V83 = 83,
    V84 = 84,
    V85 = 85,
    V86 = 86,
    V87 = 87,
    V88 = 88,
    V89 = 89,
    V90 = 90,
    V91 = 91,
    V92 = 92,
    V93 = 93,
    V94 = 94,
    V95 = 95,
    V96 = 96,
    V97 = 97,
    V98 = 98,
    V99 = 99,
    V100 = 100,
    V101 = 101,
    V102 = 102,
    V103 = 103,
    V104 = 104,
    V105 = 105,
    V106 = 106,
    V107 = 107,
    V108 = 108,
    V109 = 109,
    V110 = 110,
    V111 = 111,
    V112 = 112,
    V113 = 113,
    V114 = 114,
    V115 = 115,
    V116 = 116,
    V117 = 117,
    V118 = 118,
    V119 = 119,
    V120 = 120,
    V121 = 121,
    V122 = 122,
    V123 = 123,
    V124 = 124,
    V125 = 125,
    V126 = 126,
    V127(u16) = 127,
    V128 { text: Str } = 128,
    V129 = 129,
    V130 = 130,
    V131 = 131,
    V132 = 132,
    V133 = 133,
    V134 = 134,
    V135 = 135,
    V136 = 136,
    V137 = 137,
    V138 = 138,
    V139 = 139,
    V140 = 140,
    V141 = 141,
    V142 = 142,
    V143 = 143,
    V144 = 144,
    V145 = 145,
    V146 = 146,
    V147 = 147,
    V148 = 148,
    V149 = 149,
    V150 = 150,
    V151 = 151,
    V152 = 152,
    V153 = 153,
    V154 = 154,
    V155 = 155,
    V156 = 156,
    V157 = 157,
    V158 = 158,
    V159 = 159,
    V160 = 160,
    V161 = 161,
    V162 = 162,
    V163 = 163,
    V164 = 164,
    V165 = 165,
    V166 = 166,
    V167 = 167,
    V168 = 168,
    V169 = 169,
    V170 = 170,
    V171 = 171,
    V172 = 172,
    V173 = 173,
    V174 = 174,
    V175 = 175,
    V176 = 176,
    V177 = 177,
    V178 = 178,
    V179 = 179,
    V180 = 180,
    V181 = 181,
    V182 = 182,
    V183 = 183,
    V184 = 184,
    V185 = 185,
    V186 = 186,
    V187 = 187,
    V188 = 188,
    V189 = 189,
    V190 = 190,
    V191 = 191,
    V192 = 192,
    V193 = 193,
    V194 = 194,
    V195 = 195,
    V196 = 196,
    V197 = 197,
    V198 = 198,
    V199 = 199,
    V200 = 200,
    V201 = 201,
    V202 = 202,
    V203 = 203,
    V204 = 204,
    V205 = 205,
    V206 = 206,
    V207 = 207,
    V208 = 208,
    V209 = 209,
    V210 = 210,
    V211 = 211,
    V212 = 212,
    V213 = 213,
    V214 = 214,
    V215 = 215,
    V216 = 216,
    V217 = 217,
    V218 = 218,
    V219 = 219,
    V220 = 220,
    V221 = 221,
    V222 = 222,
    V223 = 223,
    V224 = 224,
    V225 = 225,
    V226 = 226,
    V227 = 227,
    V228 = 228,
    V229 = 229,
    V230 = 230,
    V231 = 231,
    V232 = 232,
    V233 = 233,
    V234 = 234,
    V235 = 235,
    V236 = 236,
    V237 = 237,
    V238 = 238,
    V239 = 239,
    V240 = 240,
    V241 = 241,
    V242 = 242,
    V243 = 243,
    V244 = 244,
    V245 = 245,
    V246 = 246,
    V247 = 247,
    V248 = 248,
    V249 = 249,
    V250 = 250,
    V251 = 251,
    V252 = 252,
    V253(u16) = 253,
    V254 { text: Str } = 254,
    V255 = 255,
}

#[blubber::schema(account, namespace = "qa:full256-schema")]
pub struct Full256SchemaAccount {
    pub choice: Full256Schema,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, blubber::Fixed)]
#[repr(u8)]
pub enum Full256Fixed {
    V0 = 0,
    V1 = 1,
    V2 = 2,
    V3 = 3,
    V4 = 4,
    V5 = 5,
    V6 = 6,
    V7 = 7,
    V8 = 8,
    V9 = 9,
    V10 = 10,
    V11 = 11,
    V12 = 12,
    V13 = 13,
    V14 = 14,
    V15 = 15,
    V16 = 16,
    V17 = 17,
    V18 = 18,
    V19 = 19,
    V20 = 20,
    V21 = 21,
    V22 = 22,
    V23 = 23,
    V24 = 24,
    V25 = 25,
    V26 = 26,
    V27 = 27,
    V28 = 28,
    V29 = 29,
    V30 = 30,
    V31 = 31,
    V32 = 32,
    V33 = 33,
    V34 = 34,
    V35 = 35,
    V36 = 36,
    V37 = 37,
    V38 = 38,
    V39 = 39,
    V40 = 40,
    V41 = 41,
    V42 = 42,
    V43 = 43,
    V44 = 44,
    V45 = 45,
    V46 = 46,
    V47 = 47,
    V48 = 48,
    V49 = 49,
    V50 = 50,
    V51 = 51,
    V52 = 52,
    V53 = 53,
    V54 = 54,
    V55 = 55,
    V56 = 56,
    V57 = 57,
    V58 = 58,
    V59 = 59,
    V60 = 60,
    V61 = 61,
    V62 = 62,
    V63 = 63,
    V64 = 64,
    V65 = 65,
    V66 = 66,
    V67 = 67,
    V68 = 68,
    V69 = 69,
    V70 = 70,
    V71 = 71,
    V72 = 72,
    V73 = 73,
    V74 = 74,
    V75 = 75,
    V76 = 76,
    V77 = 77,
    V78 = 78,
    V79 = 79,
    V80 = 80,
    V81 = 81,
    V82 = 82,
    V83 = 83,
    V84 = 84,
    V85 = 85,
    V86 = 86,
    V87 = 87,
    V88 = 88,
    V89 = 89,
    V90 = 90,
    V91 = 91,
    V92 = 92,
    V93 = 93,
    V94 = 94,
    V95 = 95,
    V96 = 96,
    V97 = 97,
    V98 = 98,
    V99 = 99,
    V100 = 100,
    V101 = 101,
    V102 = 102,
    V103 = 103,
    V104 = 104,
    V105 = 105,
    V106 = 106,
    V107 = 107,
    V108 = 108,
    V109 = 109,
    V110 = 110,
    V111 = 111,
    V112 = 112,
    V113 = 113,
    V114 = 114,
    V115 = 115,
    V116 = 116,
    V117 = 117,
    V118 = 118,
    V119 = 119,
    V120 = 120,
    V121 = 121,
    V122 = 122,
    V123 = 123,
    V124 = 124,
    V125 = 125,
    V126 = 126,
    V127 = 127,
    V128 = 128,
    V129 = 129,
    V130 = 130,
    V131 = 131,
    V132 = 132,
    V133 = 133,
    V134 = 134,
    V135 = 135,
    V136 = 136,
    V137 = 137,
    V138 = 138,
    V139 = 139,
    V140 = 140,
    V141 = 141,
    V142 = 142,
    V143 = 143,
    V144 = 144,
    V145 = 145,
    V146 = 146,
    V147 = 147,
    V148 = 148,
    V149 = 149,
    V150 = 150,
    V151 = 151,
    V152 = 152,
    V153 = 153,
    V154 = 154,
    V155 = 155,
    V156 = 156,
    V157 = 157,
    V158 = 158,
    V159 = 159,
    V160 = 160,
    V161 = 161,
    V162 = 162,
    V163 = 163,
    V164 = 164,
    V165 = 165,
    V166 = 166,
    V167 = 167,
    V168 = 168,
    V169 = 169,
    V170 = 170,
    V171 = 171,
    V172 = 172,
    V173 = 173,
    V174 = 174,
    V175 = 175,
    V176 = 176,
    V177 = 177,
    V178 = 178,
    V179 = 179,
    V180 = 180,
    V181 = 181,
    V182 = 182,
    V183 = 183,
    V184 = 184,
    V185 = 185,
    V186 = 186,
    V187 = 187,
    V188 = 188,
    V189 = 189,
    V190 = 190,
    V191 = 191,
    V192 = 192,
    V193 = 193,
    V194 = 194,
    V195 = 195,
    V196 = 196,
    V197 = 197,
    V198 = 198,
    V199 = 199,
    V200 = 200,
    V201 = 201,
    V202 = 202,
    V203 = 203,
    V204 = 204,
    V205 = 205,
    V206 = 206,
    V207 = 207,
    V208 = 208,
    V209 = 209,
    V210 = 210,
    V211 = 211,
    V212 = 212,
    V213 = 213,
    V214 = 214,
    V215 = 215,
    V216 = 216,
    V217 = 217,
    V218 = 218,
    V219 = 219,
    V220 = 220,
    V221 = 221,
    V222 = 222,
    V223 = 223,
    V224 = 224,
    V225 = 225,
    V226 = 226,
    V227 = 227,
    V228 = 228,
    V229 = 229,
    V230 = 230,
    V231 = 231,
    V232 = 232,
    V233 = 233,
    V234 = 234,
    V235 = 235,
    V236 = 236,
    V237 = 237,
    V238 = 238,
    V239 = 239,
    V240 = 240,
    V241 = 241,
    V242 = 242,
    V243 = 243,
    V244 = 244,
    V245 = 245,
    V246 = 246,
    V247 = 247,
    V248 = 248,
    V249 = 249,
    V250 = 250,
    V251 = 251,
    V252 = 252,
    V253 = 253,
    V254 = 254,
    V255 = 255,
}

#[blubber::schema(account, namespace = "qa:full256-fixed")]
pub struct Full256FixedAccount {
    pub choice: Full256Fixed,
    pub list: List<Full256Fixed>,
}

macro_rules! define_full_256_helpers {
    (
        units: [$(($u_ident:ident, $u_tag:literal)),* $(,)?],
        tuples: [$(($t_ident:ident, $t_tag:literal)),* $(,)?],
        named: [$(($n_ident:ident, $n_tag:literal)),* $(,)?]
    ) => {

        fn full256_fixed_from_tag(tag: u8) -> Full256Fixed {
            match tag {
                $($u_tag => Full256Fixed::$u_ident,)*
                $($t_tag => Full256Fixed::$t_ident,)*
                $($n_tag => Full256Fixed::$n_ident,)*
            }
        }

        fn full256_fixed_to_tag(value: Full256Fixed) -> u8 {
            match value {
                $(Full256Fixed::$u_ident => $u_tag,)*
                $(Full256Fixed::$t_ident => $t_tag,)*
                $(Full256Fixed::$n_ident => $n_tag,)*
            }
        }

        fn full256_schema_init(tag: u8) -> Full256SchemaInit<'static> {
            match tag {
                $($u_tag => Full256SchemaInit::$u_ident,)*
                $($t_tag => Full256SchemaInit::$t_ident(u16::from(tag) * 3 + 1),)*
                $($n_tag => Full256SchemaInit::$n_ident { text: "v256" },)*
            }
        }

        fn full256_schema_tag(value: Full256SchemaRef<'_>) -> u8 {
            match value {
                $(Full256SchemaRef::$u_ident => $u_tag,)*
                $(Full256SchemaRef::$t_ident(v) => {
                    assert_eq!(v, u16::from($t_tag as u8) * 3 + 1);
                    $t_tag
                })*
                $(Full256SchemaRef::$n_ident { text } => {
                    assert_eq!(text, "v256");
                    $n_tag
                })*
            }
        }
    };
}

define_full_256_helpers!(
    units: [
        (V0, 0), (V3, 3), (V4, 4), (V5, 5), (V6, 6), (V7, 7), (V8, 8), (V9, 9),
        (V10, 10), (V11, 11), (V12, 12), (V13, 13), (V14, 14), (V15, 15),
        (V16, 16), (V17, 17), (V18, 18), (V19, 19), (V20, 20), (V21, 21), (V22, 22), (V23, 23),
        (V24, 24), (V25, 25), (V26, 26), (V27, 27), (V28, 28), (V29, 29), (V30, 30), (V31, 31),
        (V32, 32), (V33, 33), (V34, 34), (V35, 35), (V36, 36), (V37, 37), (V38, 38), (V39, 39),
        (V40, 40), (V41, 41), (V42, 42), (V43, 43), (V44, 44), (V45, 45), (V46, 46), (V47, 47),
        (V48, 48), (V49, 49), (V50, 50), (V51, 51), (V52, 52), (V53, 53), (V54, 54), (V55, 55),
        (V56, 56), (V57, 57), (V58, 58), (V59, 59), (V60, 60), (V61, 61), (V62, 62), (V63, 63),
        (V64, 64), (V65, 65), (V66, 66), (V67, 67), (V68, 68), (V69, 69), (V70, 70), (V71, 71),
        (V72, 72), (V73, 73), (V74, 74), (V75, 75), (V76, 76), (V77, 77), (V78, 78), (V79, 79),
        (V80, 80), (V81, 81), (V82, 82), (V83, 83), (V84, 84), (V85, 85), (V86, 86), (V87, 87),
        (V88, 88), (V89, 89), (V90, 90), (V91, 91), (V92, 92), (V93, 93), (V94, 94), (V95, 95),
        (V96, 96), (V97, 97), (V98, 98), (V99, 99), (V100, 100), (V101, 101), (V102, 102), (V103, 103),
        (V104, 104), (V105, 105), (V106, 106), (V107, 107), (V108, 108), (V109, 109), (V110, 110), (V111, 111),
        (V112, 112), (V113, 113), (V114, 114), (V115, 115), (V116, 116), (V117, 117), (V118, 118), (V119, 119),
        (V120, 120), (V121, 121), (V122, 122), (V123, 123), (V124, 124), (V125, 125), (V126, 126),
        (V129, 129), (V130, 130), (V131, 131), (V132, 132), (V133, 133), (V134, 134), (V135, 135),
        (V136, 136), (V137, 137), (V138, 138), (V139, 139), (V140, 140), (V141, 141), (V142, 142), (V143, 143),
        (V144, 144), (V145, 145), (V146, 146), (V147, 147), (V148, 148), (V149, 149), (V150, 150), (V151, 151),
        (V152, 152), (V153, 153), (V154, 154), (V155, 155), (V156, 156), (V157, 157), (V158, 158), (V159, 159),
        (V160, 160), (V161, 161), (V162, 162), (V163, 163), (V164, 164), (V165, 165), (V166, 166), (V167, 167),
        (V168, 168), (V169, 169), (V170, 170), (V171, 171), (V172, 172), (V173, 173), (V174, 174), (V175, 175),
        (V176, 176), (V177, 177), (V178, 178), (V179, 179), (V180, 180), (V181, 181), (V182, 182), (V183, 183),
        (V184, 184), (V185, 185), (V186, 186), (V187, 187), (V188, 188), (V189, 189), (V190, 190), (V191, 191),
        (V192, 192), (V193, 193), (V194, 194), (V195, 195), (V196, 196), (V197, 197), (V198, 198), (V199, 199),
        (V200, 200), (V201, 201), (V202, 202), (V203, 203), (V204, 204), (V205, 205), (V206, 206), (V207, 207),
        (V208, 208), (V209, 209), (V210, 210), (V211, 211), (V212, 212), (V213, 213), (V214, 214), (V215, 215),
        (V216, 216), (V217, 217), (V218, 218), (V219, 219), (V220, 220), (V221, 221), (V222, 222), (V223, 223),
        (V224, 224), (V225, 225), (V226, 226), (V227, 227), (V228, 228), (V229, 229), (V230, 230), (V231, 231),
        (V232, 232), (V233, 233), (V234, 234), (V235, 235), (V236, 236), (V237, 237), (V238, 238), (V239, 239),
        (V240, 240), (V241, 241), (V242, 242), (V243, 243), (V244, 244), (V245, 245), (V246, 246), (V247, 247),
        (V248, 248), (V249, 249), (V250, 250), (V251, 251), (V252, 252), (V255, 255)
    ],
    tuples: [(V1, 1), (V127, 127), (V253, 253)],
    named: [(V2, 2), (V128, 128), (V254, 254)]
);

fn sha256_identity(namespace: &str, epoch: u32, descriptor: &[u8]) -> [u8; 8] {
    let mut hash = Sha256::new();
    hash.update(b"blubber\0schema\0");
    hash.update(1u32.to_le_bytes());
    hash.update((namespace.len() as u32).to_le_bytes());
    hash.update(namespace.as_bytes());
    hash.update(epoch.to_le_bytes());
    hash.update((descriptor.len() as u32).to_le_bytes());
    hash.update(descriptor);
    let digest = hash.finalize();
    digest[..8].try_into().unwrap()
}

#[test]
fn malformed_inactive_metadata_vs_active_bytes_matches_spec() -> Result<()> {
    // 1. Inactive variant metadata with invalid child / depth is rejected by certify even if
    //    wire bytes only ever select a unit tag.
    const VALID_TABLE: [u32; 32] = [
        1, 2, 1, 0, 0, 0, 0, 0, // child node 0: u16
        12, 0, 0, 0, 0, 0, 0, 0, // variant tag 0: unit
        12, 7, 1, 0, 0, 0, 0, 0, // variant tag 7: payload node 0
        11, 0, 2, 2, 0, 8, 0, 0, // enum root
    ];
    let checked = certify(&VALID_TABLE, 24, MAX_DEPTH).unwrap();
    let layout = Layout::Flat { checked };
    // Wire bytes `[0]` select unit tag 0 cleanly even at depth 1.
    assert_eq!(validate(&[0], &layout, 1), Ok(()));
    assert_eq!(
        validate(&[7, 1, 2], &layout, 1),
        Err(ErrorKind::DepthExceeded.into())
    );
    // Corrupt the inactive variant's metadata (tag 7 child pointer out of bounds / bad kind).
    let mut corrupt_inactive = VALID_TABLE;
    corrupt_inactive[19] = 24; // points to root instead of earlier child
    assert!(certify(&corrupt_inactive, 24, MAX_DEPTH).is_none());
    let mut bad_inactive_payload_flag = VALID_TABLE;
    bad_inactive_payload_flag[18] = 2; // invalid has_payload flag
    assert!(certify(&bad_inactive_payload_flag, 24, MAX_DEPTH).is_none());

    // 2. Active bytes vs corrupted sibling field / active struct sibling field under lazy vs checked.
    let mut bytes = [0u8; 256];
    let mut store = SliceStore::new(&mut bytes);
    let account = SparseAccount::initialize(
        &mut store,
        SparseAccountInit {
            fixed: SparseFixed::Zero(true),
            variable: SparseSchemaInit::NearMax { label: "ok" },
            sibling: "tail",
        },
    )?;
    let used = account.used_len() as usize;
    account.commit()?;

    // Corrupt sibling field's UTF-8 byte (last byte of used region).
    let mut sibling_corrupt = bytes[..used].to_vec();
    sibling_corrupt[used - 1] = 0xff;
    let sibling_fault = Error::new(ErrorKind::InvalidUtf8, (used - 1) as u32);
    assert_eq!(
        SparseAccount::load(&sibling_corrupt).err(),
        Some(sibling_fault)
    );

    if cfg!(feature = "verify-on-load") {
        assert_eq!(
            SparseAccount::load_trusted(&sibling_corrupt).err(),
            Some(sibling_fault)
        );
    } else {
        // Lazy read and lazy edit of the active enum succeed while sibling UTF-8 is corrupt.
        let trusted = SparseAccount::load_trusted(&sibling_corrupt)?;
        assert!(matches!(
            trusted.try_variable()?,
            SparseSchemaRef::NearMax { label: "ok" }
        ));
        assert_eq!(trusted.try_sibling().err(), Some(sibling_fault));
        assert_eq!(trusted.validate(), Err(sibling_fault));

        let mut work = sibling_corrupt.clone();
        work.resize(used + 32, 0xa5);
        let mut store = SliceStore::new(&mut work);
        let mut edit = SparseAccount::load_trusted_mut(&mut store)?;
        edit.variable_mut().set(SparseSchemaInit::Max)?;
        assert!(edit.variable_mut().is_max()?);
        edit.variable_mut().set(SparseSchemaInit::One(9))?;
        assert!(matches!(edit.try_variable()?, SparseSchemaRef::One(9)));
        // Untouched corrupt sibling still fails checked validation.
        assert!(matches!(
            edit.validate(),
            Err(Error::Fault {
                kind: ErrorKind::InvalidUtf8,
                ..
            })
        ));
        // Repairing sibling makes the account fully valid again.
        edit.sibling_mut().set("repaired")?;
        edit.validate()?;
        edit.commit()?;
        SparseAccount::load(&work)?.validate()?;
    }

    // 3. Active named-struct variant with one corrupt field (invalid UTF-8 in `note`) while
    //    lazily reading/editing the other field (`fills`) in the same active variant.
    let mut order_buf = [0u8; 256];
    let mut order_store = SliceStore::new(&mut order_buf);
    let order_acc = MapGrowthAccount::initialize(
        &mut order_store,
        MapGrowthAccountInit {
            counter: 7,
            orders: &[(
                1,
                OrderStateInit::Filled {
                    note: "ab",
                    fills: &[10, 20],
                },
            )],
            sibling: "ok",
        },
    )?;
    let order_used = order_acc.used_len() as usize;
    order_acc.commit()?;

    // Locate "ab" inside the serialized bytes and corrupt 'b' -> 0xff.
    let note_pos = order_buf[..order_used]
        .windows(2)
        .position(|w| w == b"ab")
        .unwrap();
    let mut active_partial_corrupt = order_buf[..order_used].to_vec();
    active_partial_corrupt[note_pos + 1] = 0xff;
    let active_fault = Error::new(ErrorKind::InvalidUtf8, (note_pos + 1) as u32);
    assert_eq!(
        MapGrowthAccount::load(&active_partial_corrupt).err(),
        Some(active_fault)
    );
    if cfg!(feature = "verify-on-load") {
        assert_eq!(
            MapGrowthAccount::load_trusted(&active_partial_corrupt).err(),
            Some(active_fault)
        );
    } else {
        let trusted = MapGrowthAccount::load_trusted(&active_partial_corrupt)?;
        let Some(OrderStateRef::Filled(filled)) = trusted.try_orders()?.try_get(&1)? else {
            panic!("expected filled variant");
        };
        assert_eq!(filled.try_fills()?.try_get(0)?, Some(10));
        assert_eq!(filled.try_fills()?.try_get(1)?, Some(20));
        assert_eq!(filled.try_note(), Err(active_fault));
        assert_eq!(trusted.try_sibling()?, "ok");
    }
    Ok(())
}

#[test]
fn all_256_tags_sparse_and_gaps_preserve_offset_and_poison() -> Result<()> {
    let declared_schema: &[u8] = &[0, 1, 127, 128, 254, 255];
    let declared_fixed: &[u8] = &[0, 127, 255];

    for tag in 0..=255u8 {
        // Variable enum check across all 256 tag bytes.
        let var_wire: Vec<u8> = match tag {
            1 => vec![tag, 42],
            128 => vec![tag, 0x34, 0x12],
            254 => vec![tag, b'z'],
            _ => vec![tag],
        };
        let view = View::new(&var_wire, SparseSchema::LAYOUT, 100)?;
        if declared_schema.contains(&tag) {
            assert_eq!(view.validate(), Ok(()), "declared schema tag {tag}");
            let read = view.read::<SparseSchema>()?;
            match (tag, read) {
                (0, SparseSchemaRef::Zero)
                | (1, SparseSchemaRef::One(42))
                | (127, SparseSchemaRef::Mid)
                | (128, SparseSchemaRef::High(0x1234))
                | (254, SparseSchemaRef::NearMax { label: "z" })
                | (255, SparseSchemaRef::Max) => {}
                _ => panic!("unexpected variant for tag {tag}"),
            }
        } else {
            assert_eq!(
                view.validate(),
                Err(Error::new(ErrorKind::InvalidTag, 100)),
                "gap schema tag {tag}"
            );
            assert_eq!(
                view.read::<SparseSchema>().err(),
                Some(Error::new(ErrorKind::InvalidTag, 100)),
                "gap schema read {tag}"
            );
        }

        // Fixed enum check across all 256 tag bytes.
        let fixed_wire = [tag, 1u8];
        if declared_fixed.contains(&tag) {
            let decoded = SparseFixed::decode(&fixed_wire)?;
            let mut reencoded = [0u8; 2];
            Fixed::encode_into(decoded, &mut reencoded);
            assert_eq!(reencoded, fixed_wire);
            assert_eq!(
                validate(&fixed_wire, SparseFixed::LAYOUT, MAX_DEPTH),
                Ok(())
            );
        } else {
            assert_eq!(
                SparseFixed::decode(&fixed_wire),
                Err(Error::new(ErrorKind::InvalidTag, 0)),
                "gap fixed tag {tag}"
            );
            assert_eq!(
                validate(&fixed_wire, SparseFixed::LAYOUT, MAX_DEPTH),
                Err(Error::new(ErrorKind::InvalidTag, 0)),
                "gap fixed validate {tag}"
            );
        }
    }

    // Account-level lazy poison test on an undeclared gap tag in SparseAccount.
    #[cfg(not(feature = "verify-on-load"))]
    {
        let mut bytes = [0u8; 64];
        let mut store = SliceStore::new(&mut bytes);
        let acc = SparseAccount::initialize(
            &mut store,
            SparseAccountInit {
                fixed: SparseFixed::Max { flag: true },
                variable: SparseSchemaInit::Max,
                sibling: "s",
            },
        )?;
        let used = acc.used_len() as usize;
        acc.commit()?;

        let var_offset = View::load::<SparseAccount>(&bytes, SparseAccount::DISCRIMINATOR)?
            .field(1)?
            .base() as usize;
        assert_eq!(bytes[var_offset], 255);
        for gap_tag in [2u8, 64, 126, 129, 253] {
            let mut damaged = bytes[..used].to_vec();
            damaged[var_offset] = gap_tag;
            let before = damaged.clone();
            let mut store = SliceStore::new(&mut damaged);
            let mut edit = SparseAccount::load_trusted_mut(&mut store)?;
            let expected = Error::new(ErrorKind::InvalidTag, var_offset as u32);
            assert_eq!(edit.variable_mut().is_max(), Err(expected));
            assert_eq!(
                edit.variable_mut().set(SparseSchemaInit::Zero),
                Err(expected)
            );
            assert!(store.is_poisoned());
            assert_eq!(damaged, before);
        }
    }
    Ok(())
}

#[test]
fn stale_same_layout_projections_fail_with_invalid_plan() -> Result<()> {
    use blubber_core::raw::{begin_apply, plan_replace, resolve, InlinePath, Step};

    let mut bytes = [0u8; 128];
    let mut store = SliceStore::new(&mut bytes);
    let acc = SameWidthAccount::initialize(
        &mut store,
        SameWidthAccountInit {
            fixed_enum: SameWidthFixedInit::Ask(0x1122),
            text_enum: SameWidthTextInit::Alpha { body: "same" },
            by_key: &[(5, SameWidthTextInit::Alpha { body: "abcd" })],
            tail: "end",
        },
    )?;
    let used = acc.used_len();
    acc.commit()?;

    let root = View::load::<SameWidthAccount>(&bytes, SameWidthAccount::DISCRIMINATOR)?;
    let fixed_enum_tag_pos = root.field(0)?.base() as usize;
    let text_enum_tag_pos = root.field(1)?.base() as usize;
    let map_base = root.field(2)?.base() as usize;
    assert_eq!(bytes[fixed_enum_tag_pos], 3);
    assert_eq!(bytes[text_enum_tag_pos], 1);

    // 1. Fixed-payload variable enum: Ask(u16)=3 -> Bid(u16)=9 (identical 2-byte payload).
    let mut fixed_path = InlinePath::root_field(0);
    fixed_path.push(Step::Variant(3)).unwrap();
    let plan = plan_replace(
        &bytes,
        used,
        SameWidthAccount::LAYOUT,
        &fixed_path,
        2,
        bytes.len() as u32,
    )?;
    // Positive control: the plan is ready before the same-layout tag flip.
    assert_eq!(plan.check_ready(&bytes), Ok(()));
    let mut flipped = bytes;
    flipped[fixed_enum_tag_pos] = 9;
    let snapshot = flipped;
    assert_eq!(
        plan.check_ready(&flipped),
        Err(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(
        begin_apply(&mut flipped, plan).err(),
        Some(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(flipped, snapshot);

    // 2. Variable-payload named enum: Alpha{body}=1 -> Beta{body}=2 (identical 4-byte string).
    let mut text_path = InlinePath::root_field(1);
    text_path.push(Step::Variant(1)).unwrap();
    let plan = plan_replace(
        &bytes,
        used,
        SameWidthAccount::LAYOUT,
        &text_path,
        4,
        bytes.len() as u32,
    )?;
    // Positive control: the plan is ready before the same-layout tag flip.
    assert_eq!(plan.check_ready(&bytes), Ok(()));
    let mut flipped = bytes;
    flipped[text_enum_tag_pos] = 2;
    let snapshot = flipped;
    assert_eq!(
        plan.check_ready(&flipped),
        Err(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(
        begin_apply(&mut flipped, plan).err(),
        Some(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(flipped, snapshot);

    // 3. Nested inside a Map<u8, SameWidthText>: entry 0 tag flips 1 -> 2 at identical width.
    let mut map_path = InlinePath::root_field(2);
    map_path.push(Step::Index(0)).unwrap();
    map_path.push(Step::Variant(1)).unwrap();
    let span = resolve(&bytes, SameWidthAccount::LAYOUT, &map_path)?;
    assert_eq!(&bytes[span.start as usize..span.end as usize], b"abcd");
    let map_val_tag_pos = span.start as usize - 1;
    assert!(map_val_tag_pos > map_base);
    assert_eq!(bytes[map_val_tag_pos], 1);

    let plan = plan_replace(
        &bytes,
        used,
        SameWidthAccount::LAYOUT,
        &map_path,
        4,
        bytes.len() as u32,
    )?;
    // Positive control: the plan is ready before the same-layout tag flip.
    assert_eq!(plan.check_ready(&bytes), Ok(()));
    let mut flipped = bytes;
    flipped[map_val_tag_pos] = 2;
    let snapshot = flipped;
    assert_eq!(
        plan.check_ready(&flipped),
        Err(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(
        begin_apply(&mut flipped, plan).err(),
        Some(ErrorKind::InvalidPlan.into())
    );
    assert_eq!(flipped, snapshot);
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RefOrder {
    Idle,
    Queued(u64),
    Filled { note: String, fills: Vec<u64> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RefBook {
    counter: u64,
    side: Side,
    state: RefOrder,
    orders: BTreeMap<u8, RefOrder>,
    history: Vec<RefOrder>,
    fixed_list: Vec<Side>,
    fixed_map: BTreeMap<u8, Side>,
    optional: Option<RefOrder>,
    sibling: String,
}

fn check_order_ref(actual: OrderStateRef<'_>, expected: &RefOrder) -> Result<()> {
    match (actual, expected) {
        (OrderStateRef::Idle, RefOrder::Idle) => Ok(()),
        (OrderStateRef::Queued(a), RefOrder::Queued(b)) => {
            assert_eq!(a, *b);
            Ok(())
        }
        (OrderStateRef::Filled(a), RefOrder::Filled { note, fills }) => {
            assert_eq!(a.try_note()?, note.as_str());
            let mut got = Vec::new();
            for item in a.try_fills()?.try_iter() {
                got.push(item?);
            }
            assert_eq!(&got, fills);
            Ok(())
        }
        (a, b) => panic!(
            "order mismatch: actual tag {:?}, expected {b:?}",
            core::mem::discriminant(&a)
        ),
    }
}

fn verify_book(bytes: &[u8], expected: &RefBook) -> Result<()> {
    let read = OrderBook::load(bytes)?;
    read.validate()?;
    assert_eq!(read.try_counter()?, expected.counter);
    assert_eq!(read.try_side()?, expected.side);
    check_order_ref(read.try_state()?, &expected.state)?;

    let orders = read.try_orders()?;
    assert_eq!(orders.try_len()?, expected.orders.len());
    for (k, v) in &expected.orders {
        let got = orders.try_get(k)?.expect("expected map key");
        check_order_ref(got, v)?;
    }

    let history = read.try_history()?;
    assert_eq!(history.try_len()?, expected.history.len());
    for (idx, v) in expected.history.iter().enumerate() {
        check_order_ref(history.try_get(idx)?.expect("expected history item"), v)?;
    }

    let fixed_list = read.try_fixed_list()?;
    assert_eq!(fixed_list.try_len()?, expected.fixed_list.len());
    for (idx, v) in expected.fixed_list.iter().enumerate() {
        assert_eq!(fixed_list.try_get(idx)?, Some(*v));
    }

    let fixed_map = read.try_fixed_map()?;
    assert_eq!(fixed_map.try_len()?, expected.fixed_map.len());
    for (k, v) in &expected.fixed_map {
        assert_eq!(fixed_map.try_get(k)?, Some(*v));
    }

    match (read.try_optional()?, &expected.optional) {
        (None, None) => {}
        (Some(a), Some(b)) => check_order_ref(a, b)?,
        _ => panic!("optional mismatch"),
    }

    assert_eq!(read.try_sibling()?, expected.sibling.as_str());
    Ok(())
}

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn gen_note(rng: &mut XorShift64) -> &'static str {
    const NOTES: &[&str] = &[
        "",
        "a",
        "xy",
        "order",
        "λ-utf8",
        "longer-enum-payload-string",
    ];
    NOTES[(rng.next() as usize) % NOTES.len()]
}

fn gen_fills(rng: &mut XorShift64) -> &'static [u64] {
    const FILLS: &[&[u64]] = &[&[], &[1], &[10, 20], &[7, 8, 9, 10]];
    FILLS[(rng.next() as usize) % FILLS.len()]
}

fn gen_side(rng: &mut XorShift64) -> Side {
    let val = (rng.next() & 0xffff) as u16;
    if rng.next() & 1 == 0 {
        Side::Bid(val)
    } else {
        Side::Ask { price: val }
    }
}

fn gen_order(rng: &mut XorShift64) -> (OrderStateInit<'static>, RefOrder) {
    match rng.next() % 3 {
        0 => (OrderStateInit::Idle, RefOrder::Idle),
        1 => {
            let v = rng.next();
            (OrderStateInit::Queued(v), RefOrder::Queued(v))
        }
        _ => {
            let note = gen_note(rng);
            let fills = gen_fills(rng);
            (
                OrderStateInit::Filled { note, fills },
                RefOrder::Filled {
                    note: note.to_string(),
                    fills: fills.to_vec(),
                },
            )
        }
    }
}

#[test]
fn random_structured_enum_edit_sequences_match_reference_model() -> Result<()> {
    let mut rng = XorShift64(0x5eed_cafe_1234_9876);
    let mut storage = vec![0u8; 4096];
    let mut store = SliceStore::new(&mut storage);
    let mut model = RefBook {
        counter: 1,
        side: Side::Bid(100),
        state: RefOrder::Idle,
        orders: BTreeMap::from([(1, RefOrder::Idle), (2, RefOrder::Queued(55))]),
        history: vec![RefOrder::Idle],
        fixed_list: vec![Side::Bid(1), Side::Ask { price: 2 }],
        fixed_map: BTreeMap::from([(1, Side::Bid(10))]),
        optional: Some(RefOrder::Queued(9)),
        sibling: "sentinel".to_string(),
    };
    OrderBook::initialize(
        &mut store,
        OrderBookInit {
            counter: 1,
            side: Side::Bid(100),
            state: OrderStateInit::Idle,
            orders: &[(1, OrderStateInit::Idle), (2, OrderStateInit::Queued(55))],
            history: &[OrderStateInit::Idle],
            fixed_list: &[Side::Bid(1), Side::Ask { price: 2 }],
            fixed_map: &[(1, Side::Bid(10))],
            optional: Some(OrderStateInit::Queued(9)),
            sibling: "sentinel",
        },
    )?
    .commit()?;
    verify_book(&storage, &model)?;

    let steps = if cfg!(miri) { 40 } else { 220 };
    for _ in 0..steps {
        let op = rng.next() % 11;
        let mut store = SliceStore::new(&mut storage);
        let mut book = OrderBook::load_checked_mut(&mut store)?;
        match op {
            0 => {
                // Whole transition on root `state` (unit <-> tuple <-> named, grow/shrink/equal).
                let (init, ref_val) = gen_order(&mut rng);
                book.state_mut().set(init)?;
                model.state = ref_val;
            }
            1 => {
                // In-place projection edit inside active `state` variant.
                match &mut model.state {
                    RefOrder::Idle => {
                        assert!(book.state_mut().is_idle()?);
                        assert_eq!(
                            book.state_mut().queued_mut().err(),
                            Some(ErrorKind::WrongVariant.into())
                        );
                    }
                    RefOrder::Queued(v) => {
                        let next = rng.next();
                        book.state_mut().queued_mut()?.set(next)?;
                        *v = next;
                    }
                    RefOrder::Filled { note, fills } => {
                        let mut state = book.state_mut();
                        let mut filled = state.filled_mut()?;
                        if rng.next() & 1 == 0 {
                            let suffix = gen_note(&mut rng);
                            if note.len() + suffix.len() <= 64 {
                                filled.reborrow().note_mut().push_str(suffix)?;
                                note.push_str(suffix);
                            } else {
                                filled.reborrow().note_mut().set(suffix)?;
                                *note = suffix.to_string();
                            }
                        } else if fills.len() < 6 {
                            let val = rng.next();
                            filled.fills_mut().push(val)?;
                            fills.push(val);
                        } else {
                            filled.fills_mut().pop()?;
                            fills.pop();
                        }
                    }
                }
            }
            2 => {
                // Fixed enum overwrite on direct field.
                let next = gen_side(&mut rng);
                book.side_mut().set(next)?;
                model.side = next;
            }
            3 => {
                // Map<u8, OrderState> insert or overwrite.
                let key = (rng.next() % 6) as u8;
                let (init, ref_val) = gen_order(&mut rng);
                if model.orders.len() < 6 || model.orders.contains_key(&key) {
                    book.orders_mut().insert(key, init)?;
                    model.orders.insert(key, ref_val);
                }
            }
            4 => {
                // Map<u8, OrderState> in-place value transition or payload growth.
                let key = (rng.next() % 6) as u8;
                if let Some(expected) = model.orders.get_mut(&key) {
                    let mut orders = book.orders_mut();
                    let mut entry = orders.get_mut(&key)?.unwrap();
                    match expected {
                        RefOrder::Filled { note, fills } if rng.next() & 1 == 0 => {
                            let mut filled = entry.filled_mut()?;
                            if note.len() < 40 {
                                filled.reborrow().note_mut().push_str("+ok")?;
                                note.push_str("+ok");
                            } else {
                                filled.reborrow().note_mut().set("s")?;
                                *note = "s".to_string();
                            }
                            if fills.len() < 5 {
                                filled.fills_mut().push(77)?;
                                fills.push(77);
                            }
                        }
                        _ => {
                            let (init, ref_val) = gen_order(&mut rng);
                            entry.set(init)?;
                            *expected = ref_val;
                        }
                    }
                } else {
                    let (init, ref_val) = gen_order(&mut rng);
                    match book.orders_mut().entry(key)? {
                        Entry::Vacant(v) => {
                            v.insert(init)?;
                            model.orders.insert(key, ref_val);
                        }
                        Entry::Occupied(_) => panic!("unexpected occupied entry"),
                    }
                }
            }
            5 => {
                // Map<u8, OrderState> remove.
                let key = (rng.next() % 6) as u8;
                let removed = book.orders_mut().remove(&key)?.is_some();
                let expected = model.orders.remove(&key).is_some();
                assert_eq!(removed, expected);
            }
            6 => {
                // List<OrderState> push / update / pop.
                if model.history.len() < 5 && !rng.next().is_multiple_of(3) {
                    let (init, ref_val) = gen_order(&mut rng);
                    book.history_mut().push(init)?;
                    model.history.push(ref_val);
                } else if !model.history.is_empty() && rng.next() & 1 == 0 {
                    let idx = (rng.next() as usize) % model.history.len();
                    let (init, ref_val) = gen_order(&mut rng);
                    book.history_mut().with_mut(idx, |slot| slot.set(init))?;
                    model.history[idx] = ref_val;
                } else {
                    let popped = book.history_mut().pop()?.is_some();
                    let expected = model.history.pop().is_some();
                    assert_eq!(popped, expected);
                }
            }
            7 => {
                // Fixed enum list push / overwrite / pop.
                if model.fixed_list.len() < 6 && rng.next() & 1 == 0 {
                    let next = gen_side(&mut rng);
                    book.fixed_list_mut().push(next)?;
                    model.fixed_list.push(next);
                } else if !model.fixed_list.is_empty() {
                    let idx = (rng.next() as usize) % model.fixed_list.len();
                    let next = gen_side(&mut rng);
                    book.fixed_list_mut().with_mut(idx, |slot| slot.set(next))?;
                    model.fixed_list[idx] = next;
                }
            }
            8 => {
                // Fixed enum map insert / overwrite / remove.
                let key = (rng.next() % 5) as u8;
                if rng.next().is_multiple_of(3) {
                    let got = book.fixed_map_mut().remove(&key)?;
                    let exp = model.fixed_map.remove(&key);
                    assert_eq!(got, exp);
                } else {
                    let next = gen_side(&mut rng);
                    let got = book.fixed_map_mut().insert(key, next)?;
                    let exp = model.fixed_map.insert(key, next);
                    assert_eq!(got, exp);
                }
            }
            9 => {
                // Option<OrderState> transition.
                if rng.next().is_multiple_of(4) {
                    book.optional_mut().set(None)?;
                    model.optional = None;
                } else {
                    let (init, ref_val) = gen_order(&mut rng);
                    book.optional_mut().set(Some(init))?;
                    model.optional = Some(ref_val);
                }
            }
            _ => {
                // Sibling field mutation + counter bump.
                let next_note = gen_note(&mut rng);
                book.sibling_mut().set(next_note)?;
                model.sibling = next_note.to_string();
                model.counter += 1;
                book.counter_mut().set(model.counter)?;
            }
        }
        book.validate()?;
        book.commit()?;
        let _ = store;
        verify_book(&storage, &model)?;
    }

    // Exact capacity boundary check: `required - 1` fails atomically with `Capacity`
    // and preserves every byte, while `required` succeeds cleanly for the exact same edit.
    let used = OrderBook::load(&storage)?.used_len() as usize;
    let old_state_len = match &model.state {
        RefOrder::Idle => 1,
        RefOrder::Queued(_) => 9,
        RefOrder::Filled { note, fills } => 1 + 4 + note.len() + 4 + fills.len() * 8,
    };
    let boundary_note = "b".repeat(old_state_len + 32);
    let boundary_fills: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    let new_state_len = 1 + 4 + boundary_note.len() + 4 + boundary_fills.len() * 8;
    let required = used - old_state_len + new_state_len;
    assert!(required > used);

    let mut short_by_one = storage[..used].to_vec();
    short_by_one.resize(required - 1, 0xa5);
    let saved = short_by_one.clone();
    {
        let mut store = SliceStore::new(&mut short_by_one);
        let mut book = OrderBook::load_checked_mut(&mut store)?;
        let err = book
            .state_mut()
            .set(OrderStateInit::Filled {
                note: &boundary_note,
                fills: &boundary_fills,
            })
            .unwrap_err();
        assert_eq!(err, ErrorKind::Capacity.into());
        assert!(!store.is_poisoned());
    }
    assert_eq!(short_by_one, saved);

    let mut exact = storage[..used].to_vec();
    exact.resize(required, 0xa5);
    {
        let mut store = SliceStore::new(&mut exact);
        let mut book = OrderBook::load_checked_mut(&mut store)?;
        book.state_mut().set(OrderStateInit::Filled {
            note: &boundary_note,
            fills: &boundary_fills,
        })?;
        assert_eq!(book.used_len() as usize, required);
        book.validate()?;
        book.commit()?;
    }
    model.state = RefOrder::Filled {
        note: boundary_note,
        fills: boundary_fills.to_vec(),
    };
    verify_book(&exact, &model)?;
    Ok(())
}

#[cfg(feature = "alloc")]
#[test]
fn enum_in_map_growth_with_following_sibling_forces_vec_store_release() -> Result<()> {
    use blubber::VecStore;

    let init = MapGrowthAccountInit {
        counter: 0xdead_beef,
        orders: &[
            (1, OrderStateInit::Idle),
            (2, OrderStateInit::Queued(777)),
            (
                3,
                OrderStateInit::Filled {
                    note: "entry-three",
                    fills: &[31, 32],
                },
            ),
        ],
        sibling: "following-sibling-intact",
    };
    let initial_len = MapGrowthAccount::encoded_len_of(&init)? as usize;
    let mut backing = vec![0u8; initial_len];
    backing.shrink_to_fit();
    let initial_cap = backing.capacity();

    let mut store = VecStore::new(&mut backing);
    let mut account = MapGrowthAccount::initialize(&mut store, init)?;
    assert_eq!(account.used_len() as usize, initial_len);

    // 1. Grow key 1 from 1-byte Idle to a large Filled payload, forcing VecStore reallocation.
    let big_note = "g".repeat(2048);
    let big_fills: Vec<u64> = (0..64).collect();
    account
        .orders_mut()
        .get_mut(&1)?
        .unwrap()
        .set(OrderStateInit::Filled {
            note: &big_note,
            fills: &big_fills,
        })?;

    // 2. Project inside key 1 and grow further across another forced reallocation.
    let extra_note = "h".repeat(2500);
    {
        let mut orders = account.orders_mut();
        let mut entry = orders.get_mut(&1)?.unwrap();
        let mut filled = entry.filled_mut()?;
        filled.reborrow().note_mut().push_str(&extra_note)?;
        filled.fills_mut().push(999)?;
    }

    account.validate()?;
    let grown_used = account.used_len() as usize;
    account.commit()?;
    let _ = store;

    assert!(
        backing.capacity() > initial_cap,
        "expected forced VecStore reallocation"
    );
    assert!(grown_used > initial_len + 4500);

    // Verify key 1, following sibling map entries 2 and 3, and following struct sibling field.
    let read = MapGrowthAccount::load(&backing)?;
    read.validate()?;
    assert_eq!(read.counter(), 0xdead_beef);
    assert_eq!(read.sibling(), "following-sibling-intact");
    let Some(OrderStateRef::Filled(f1)) = read.orders().get(&1) else {
        panic!("expected filled key 1");
    };
    let expected_note = format!("{big_note}{extra_note}");
    assert_eq!(f1.note(), expected_note);
    let mut got_fills = Vec::new();
    for v in f1.fills().iter() {
        got_fills.push(v);
    }
    let mut exp_fills = big_fills;
    exp_fills.push(999);
    assert_eq!(got_fills, exp_fills);

    assert!(matches!(
        read.orders().get(&2),
        Some(OrderStateRef::Queued(777))
    ));
    let Some(OrderStateRef::Filled(f3)) = read.orders().get(&3) else {
        panic!("expected filled key 3");
    };
    assert_eq!(f3.note(), "entry-three");
    assert_eq!(f3.fills().iter().collect::<Vec<_>>(), [31, 32]);

    // 3. Shrink key 1 back to Idle; verify cleared tail and untouched siblings.
    let mut store = VecStore::new(&mut backing);
    let mut account = MapGrowthAccount::load_checked_mut(&mut store)?;
    account
        .orders_mut()
        .get_mut(&1)?
        .unwrap()
        .set(OrderStateInit::Idle)?;
    let shrunk_used = account.used_len() as usize;
    assert_eq!(shrunk_used, initial_len);
    account.validate()?;
    account.commit()?;
    let _ = store;
    assert!(backing[shrunk_used..grown_used].iter().all(|&b| b == 0));
    let reread = MapGrowthAccount::load(&backing)?;
    assert_eq!(reread.sibling(), "following-sibling-intact");
    assert!(matches!(
        reread.orders().get(&2),
        Some(OrderStateRef::Queued(777))
    ));
    Ok(())
}

#[test]
fn all_unit_schema_and_fixed_enums_including_tag_255() -> Result<()> {
    assert_eq!(<UnitSchema as Schema>::KIND, Kind::Variable);
    assert_eq!(<UnitSchema as Schema>::FIXED_SIZE, None);
    assert_eq!(UnitSchema::MIN_SIZE, 1);

    assert_eq!(<UnitFixed as Schema>::KIND, Kind::Fixed);
    assert_eq!(<UnitFixed as Schema>::FIXED_SIZE, Some(1));
    assert_eq!(UnitFixed::SIZE, 1);
    assert_eq!(UnitFixed::MIN_SIZE, 1);

    // Same namespace & same tag set (0, 127, 255), different enum kind (Variable vs Fixed):
    // must produce distinct canonical descriptors and distinct discriminators.
    assert_ne!(
        UnitSchemaAccount::WIRE_DESCRIPTOR_BYTES,
        UnitFixedAccount::WIRE_DESCRIPTOR_BYTES
    );
    assert_ne!(
        UnitSchemaAccount::DISCRIMINATOR,
        UnitFixedAccount::DISCRIMINATOR
    );
    assert_eq!(
        UnitSchemaAccount::DISCRIMINATOR,
        sha256_identity(
            UnitSchemaAccount::NAMESPACE,
            UnitSchemaAccount::SEMANTIC_EPOCH,
            UnitSchemaAccount::WIRE_DESCRIPTOR_BYTES
        )
    );
    assert_eq!(
        UnitFixedAccount::DISCRIMINATOR,
        sha256_identity(
            UnitFixedAccount::NAMESPACE,
            UnitFixedAccount::SEMANTIC_EPOCH,
            UnitFixedAccount::WIRE_DESCRIPTOR_BYTES
        )
    );
    assert_eq!(
        UnitSchemaAccount::DISCRIMINATOR,
        account_identity(
            UnitSchemaAccount::NAMESPACE,
            0,
            UnitSchemaAccount::WIRE_DESCRIPTOR_BYTES
        )
    );

    // Exhaustive tag check across 0..=255 for both all-unit enums.
    for tag in 0..=255u8 {
        let wire = [tag];
        let is_valid = matches!(tag, 0 | 127 | 255);
        assert_eq!(
            validate(&wire, UnitSchema::LAYOUT, MAX_DEPTH).is_ok(),
            is_valid
        );
        assert_eq!(UnitFixed::decode(&wire).is_ok(), is_valid);
        if is_valid {
            // Trailing byte on a unit variant is always InvalidBoundary at offset 1.
            assert_eq!(
                validate(&[tag, 0], UnitSchema::LAYOUT, MAX_DEPTH),
                Err(Error::new(ErrorKind::InvalidBoundary, 1))
            );
            assert_eq!(
                UnitFixed::decode(&[tag, 0]),
                Err(Error::new(ErrorKind::InvalidBoundary, 1))
            );
        }
    }

    // Account initialize, read, transition through tag 255, and commit for both.
    let mut schema_buf = [0u8; 32];
    let mut store = SliceStore::new(&mut schema_buf);
    let mut acc = UnitSchemaAccount::initialize(
        &mut store,
        UnitSchemaAccountInit {
            state: UnitSchemaInit::Idle,
        },
    )?;
    assert!(acc.state_mut().is_idle()?);
    acc.state_mut().set(UnitSchemaInit::Closed)?;
    assert!(acc.state_mut().is_closed()?);
    assert!(matches!(
        acc.state_mut().variant_mut()?,
        UnitSchemaVariantMut::Closed
    ));
    acc.state_mut().set(UnitSchemaInit::Ready)?;
    assert!(acc.state_mut().is_ready()?);
    acc.commit()?;
    assert!(matches!(
        UnitSchemaAccount::load(&schema_buf)?.try_state()?,
        UnitSchemaRef::Ready
    ));

    let mut fixed_buf = [0u8; 32];
    let mut store = SliceStore::new(&mut fixed_buf);
    let mut acc = UnitFixedAccount::initialize(
        &mut store,
        UnitFixedAccountInit {
            state: UnitFixed::Idle,
        },
    )?;
    assert_eq!(acc.state(), UnitFixed::Idle);
    acc.state_mut().set(UnitFixed::Closed)?;
    assert_eq!(acc.state(), UnitFixed::Closed);
    acc.commit()?;
    assert_eq!(
        UnitFixedAccount::load(&fixed_buf)?.state(),
        UnitFixed::Closed
    );
    Ok(())
}

fn push_child(out: &mut Vec<u8>, node: &[u8]) {
    out.extend_from_slice(&(node.len() as u32).to_le_bytes());
    out.extend_from_slice(node);
}

fn ref_struct_node(fields: &[(Option<u32>, Vec<u8>)]) -> Vec<u8> {
    let fixed_width: u32 = fields.iter().filter_map(|(w, _)| *w).sum();
    let fixed_count = fields.iter().filter(|(w, _)| w.is_some()).count() as u32;
    let var_count = fields.len() as u32 - fixed_count;
    let mut out = vec![9];
    out.extend_from_slice(&fixed_width.to_le_bytes());
    out.extend_from_slice(&fixed_count.to_le_bytes());
    out.extend_from_slice(&var_count.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    let (mut f_ord, mut v_ord, mut offset) = (0u32, 0u32, 0u32);
    for (decl, (width, child)) in fields.iter().enumerate() {
        out.extend_from_slice(&(decl as u32).to_le_bytes());
        if let Some(w) = width {
            out.push(0);
            out.extend_from_slice(&f_ord.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            f_ord += 1;
            offset += *w;
        } else {
            out.push(1);
            out.extend_from_slice(&v_ord.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            v_ord += 1;
        }
        push_child(&mut out, child);
    }
    out
}

fn ref_enum_node(is_fixed: bool, variants: &[(u8, Option<Vec<u8>>)]) -> Vec<u8> {
    let mut out = vec![11, if is_fixed { 2 } else { 1 }];
    out.extend_from_slice(&(variants.len() as u32).to_le_bytes());
    for (tag, payload) in variants {
        out.push(*tag);
        if let Some(child) = payload {
            out.push(1);
            push_child(&mut out, child);
        } else {
            out.push(0);
        }
    }
    out
}

fn ref_encode_descriptor(root_node: &[u8]) -> Vec<u8> {
    let mut out = 1u32.to_le_bytes().to_vec();
    out.extend_from_slice(root_node);
    out
}

#[test]
fn full_256_variant_schema_and_fixed_enums_compile_read_write_and_hash() -> Result<()> {
    assert_eq!(<Full256Schema as Schema>::KIND, Kind::Variable);
    assert_eq!(<Full256Schema as Schema>::FIXED_SIZE, None);
    assert_eq!(Full256Schema::MIN_SIZE, 1);

    assert_eq!(<Full256Fixed as Schema>::KIND, Kind::Fixed);
    assert_eq!(<Full256Fixed as Schema>::FIXED_SIZE, Some(1));
    assert_eq!(Full256Fixed::SIZE, 1);

    // Independently construct the canonical 256-entry Format-1 descriptors from SPEC.md
    // and verify both descriptor bytes and SHA-256 discriminators against the derive output.
    let u16_node = {
        let mut v = vec![1];
        v.extend_from_slice(&2u32.to_le_bytes());
        v
    };
    let str_node = vec![5];
    let schema_variants: Vec<(u8, Option<Vec<u8>>)> = (0..=255u8)
        .map(|tag| match tag {
            1 | 127 | 253 => (tag, Some(u16_node.clone())),
            2 | 128 | 254 => (tag, Some(str_node.clone())),
            _ => (tag, None),
        })
        .collect();
    let expected_schema_desc = ref_encode_descriptor(&ref_struct_node(&[(
        None,
        ref_enum_node(false, &schema_variants),
    )]));
    assert_eq!(
        Full256SchemaAccount::WIRE_DESCRIPTOR_BYTES,
        expected_schema_desc.as_slice()
    );
    assert_eq!(
        Full256SchemaAccount::DISCRIMINATOR,
        sha256_identity(Full256SchemaAccount::NAMESPACE, 0, &expected_schema_desc)
    );

    let fixed_variants: Vec<(u8, Option<Vec<u8>>)> = (0..=255u8).map(|tag| (tag, None)).collect();
    let fixed_enum_node = ref_enum_node(true, &fixed_variants);
    let mut fixed_list_node = vec![7, 1];
    push_child(&mut fixed_list_node, &fixed_enum_node);
    let expected_fixed_desc = ref_encode_descriptor(&ref_struct_node(&[
        (Some(1), fixed_enum_node),
        (None, fixed_list_node),
    ]));
    assert_eq!(
        Full256FixedAccount::WIRE_DESCRIPTOR_BYTES,
        expected_fixed_desc.as_slice()
    );
    assert_eq!(
        Full256FixedAccount::DISCRIMINATOR,
        sha256_identity(Full256FixedAccount::NAMESPACE, 0, &expected_fixed_desc)
    );
    assert_ne!(
        Full256SchemaAccount::DISCRIMINATOR,
        Full256FixedAccount::DISCRIMINATOR
    );

    // Exercise every tag 0..=255 on the 256-variant schema enum account, verifying the
    // literal emitted tag byte in the buffer (`buf[12]`) on every single variant.
    let mut buf = [0u8; 64];
    {
        let mut store = SliceStore::new(&mut buf);
        Full256SchemaAccount::initialize(
            &mut store,
            Full256SchemaAccountInit {
                choice: full256_schema_init(0),
            },
        )?
        .commit()?;
    }
    for tag in 0..=255u8 {
        {
            let mut store = SliceStore::new(&mut buf);
            let mut acc = Full256SchemaAccount::load_checked_mut(&mut store)?;
            acc.choice_mut().set(full256_schema_init(tag))?;
            assert_eq!(full256_schema_tag(acc.try_choice()?), tag);
            if matches!(tag, 0 | 1 | 2 | 127 | 128 | 253 | 254 | 255) {
                acc.validate()?;
            }
            acc.commit()?;
        }
        assert_eq!(
            buf[12], tag,
            "literal emitted tag byte mismatch for Full256Schema variant {tag}"
        );
    }
    // Verify tag 255 final state persists across commit and checked load.
    let read = Full256SchemaAccount::load(&buf)?;
    assert_eq!(full256_schema_tag(read.try_choice()?), 255);
    read.validate()?;

    #[cfg(feature = "alloc")]
    {
        for tag in [0u8, 1, 2, 127, 128, 253, 254, 255] {
            let init = full256_schema_init(tag);
            let mut wire = vec![0u8; Full256Schema::measure(&init)? as usize];
            Full256Schema::encode(&init, &mut wire);
            let view = View::new(&wire, Full256Schema::LAYOUT, 0)?;
            let owned = Full256Schema::decode_owned(view)?;
            let mut reencoded = vec![0u8; Full256Schema::measure_owned(&owned)? as usize];
            Full256Schema::encode_owned(&owned, &mut reencoded);
            assert_eq!(reencoded, wire);
        }
    }

    // Exercise every tag 0..=255 on the 256-variant fixed enum account & list.
    let all_fixed: Vec<Full256Fixed> = (0..=255u8).map(full256_fixed_from_tag).collect();
    for tag in 0..=255u8 {
        let v = all_fixed[tag as usize];
        let mut encoded = [0u8; 1];
        Fixed::encode_into(v, &mut encoded);
        assert_eq!(encoded, [tag]);
        let decoded = Full256Fixed::decode(&encoded)?;
        assert_eq!(decoded, v);
        assert_eq!(full256_fixed_to_tag(decoded), tag);
    }
    let mut fixed_buf = [0u8; 512];
    let mut store = SliceStore::new(&mut fixed_buf);
    let mut acc = Full256FixedAccount::initialize(
        &mut store,
        Full256FixedAccountInit {
            choice: Full256Fixed::V0,
            list: &all_fixed,
        },
    )?;
    for tag in [0u8, 1, 127, 128, 254, 255] {
        acc.choice_mut().set(full256_fixed_from_tag(tag))?;
        assert_eq!(acc.choice(), full256_fixed_from_tag(tag));
    }
    acc.validate()?;
    acc.commit()?;
    let read = Full256FixedAccount::load(&fixed_buf)?;
    assert_eq!(read.choice(), Full256Fixed::V255);
    assert_eq!(read.list().len(), 256);
    for tag in 0..=255u8 {
        assert_eq!(
            read.list().get(tag as usize),
            Some(full256_fixed_from_tag(tag))
        );
    }
    read.validate()
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn real_v011_account_fixtures_and_legacy_descriptors_match_byte_for_byte() -> Result<()> {
    // =========================================================================
    // 1. Historical v0.1.1-provenance account fixture & pinned canonical descriptor
    // =========================================================================
    // Exact 171-byte Format 1 account produced by v0.1.1 for `demo::MyAccount`
    // (pinned verbatim from git tag `v0.1.1:crates/blubber/tests/fixtures/demo.hex`).
    // Includes structs, nested List<Record>, Map<Address, u64>, Map<u16, Str>,
    // Str, List<u8>, Option<Str>, and Fixed Limits.
    const V011_MY_ACCOUNT_DISC: [u8; 8] = [0x2f, 0xfd, 0x82, 0x02, 0x43, 0xa5, 0x8b, 0x8d];
    // Exact 367-byte Format 1 canonical descriptor for v0.1.1 `demo::MyAccount`
    // (independently verified against `v0.1.1:crates/blubber/src/identity.rs` and
    // `SHA-256(preimage("account:MyAccount", 0, desc))[..8] == V011_MY_ACCOUNT_DISC`).
    const V011_MY_ACCOUNT_DESC_HEX: &str = concat!(
        "01000000092b000000030000000600000009000000",
        "00000000000000000000000000050000000420000000",
        "01000000000100000020000000050000000108000000",
        "020000000100000000000000004500000007013f0000000900000000000000000200000002000000000000000100000000000000000100000005010000000101000000000000000b0000000701050000000104000000",
        "0300000001010000000000000015000000080106000000042000000000050000000108000000",
        "04000000010200000000000000110000000801060000000102000000000100000005",
        "050000000103000000000000000100000005",
        "060000000104000000000000000b0000000701050000000101000000",
        "070000000105000000000000000700000006010100000005",
        "0800000000020000002800000039000000090300000002000000000000000200000000000000000000000000000000010000000301000000000100000001000000050000000102000000",
    );
    const V011_MY_ACCOUNT_BYTES: [u8; 171] = [
        0x2f, 0xfd, 0x82, 0x02, 0x43, 0xa5, 0x8b, 0x8d, 0xa7, 0x00, 0x00, 0x00, 0x11, 0x11, 0x11,
        0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
        0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x00, 0x15, 0x00, 0x00, 0x00, 0x41,
        0x00, 0x00, 0x00, 0x52, 0x00, 0x00, 0x00, 0x54, 0x00, 0x00, 0x00, 0x5a, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x41, 0x02, 0x00, 0x00, 0x00, 0x07, 0x00,
        0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x22, 0x22, 0x22, 0x22, 0x22,
        0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22,
        0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x05, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x78, 0x6f, 0x6b, 0x02, 0x00, 0x00, 0x00, 0xaa, 0xbb,
        0x01, 0x6d, 0x00, 0x00, 0x00, 0x00,
    ];
    use crate::demo::{Limits, MyAccount, RecordInit};
    use blubber::Address;

    let pinned_my_desc = unhex(V011_MY_ACCOUNT_DESC_HEX);
    assert_eq!(MyAccount::NAMESPACE, "account:MyAccount");
    assert_eq!(MyAccount::SEMANTIC_EPOCH, 0);
    assert_eq!(
        MyAccount::WIRE_DESCRIPTOR_BYTES,
        pinned_my_desc.as_slice(),
        "0.2 MyAccount wire descriptor drifted from pinned v0.1.1 bytes"
    );
    assert_eq!(MyAccount::DISCRIMINATOR, V011_MY_ACCOUNT_DISC);
    assert_eq!(
        sha256_identity("account:MyAccount", 0, &pinned_my_desc),
        V011_MY_ACCOUNT_DISC
    );
    let read = MyAccount::load(&V011_MY_ACCOUNT_BYTES)?;
    read.validate()?;
    assert_eq!(read.used_len(), 167);
    assert_eq!(read.authority(), Address::new_from_array([0x11; 32]));
    assert_eq!(read.counter(), 1);
    let rec0 = read.records().get(0).unwrap();
    assert_eq!(rec0.name(), "A");
    assert_eq!(rec0.tags().iter().collect::<Vec<_>>(), [7, 9]);
    assert_eq!(
        read.balances().get(&Address::new_from_array([0x22; 32])),
        Some(5)
    );
    assert_eq!(
        read.labels().iter().collect::<Vec<_>>(),
        [(1, "x"), (256, "")]
    );
    assert_eq!(read.note(), "ok");
    assert_eq!(read.attachment().iter().collect::<Vec<_>>(), [0xaa, 0xbb]);
    assert_eq!(read.memo(), Some("m"));
    assert_eq!(
        read.limits(),
        Limits {
            enabled: true,
            limit: 2,
        }
    );

    // Edit the real v0.1.1 bytes in 0.2 across every collection/field type and re-verify.
    let mut editable = V011_MY_ACCOUNT_BYTES.to_vec();
    editable.resize(512, 0);
    {
        let mut store = SliceStore::new(&mut editable);
        let mut acc = MyAccount::load_checked_mut(&mut store)?;
        acc.counter_mut().set(42)?;
        acc.records_mut().push(RecordInit {
            name: "v02",
            tags: &[11, 22, 33],
        })?;
        acc.balances_mut()
            .insert(Address::new_from_array([0x33; 32]), 99)?;
        acc.labels_mut().insert(256, "filled")?;
        acc.note_mut().set("upgraded-from-0.1.1")?;
        acc.attachment_mut().push(0xcc)?;
        acc.memo_mut().set(None)?;
        acc.memo_mut().set(Some("restored"))?;
        acc.limits_mut().set(Limits {
            enabled: false,
            limit: 7,
        })?;
        acc.validate()?;
        acc.commit()?;
    }
    let after = MyAccount::load(&editable)?;
    after.validate()?;
    assert_eq!(after.counter(), 42);
    assert_eq!(after.records().len(), 2);
    assert_eq!(after.records().get(1).unwrap().name(), "v02");
    assert_eq!(
        after
            .records()
            .get(1)
            .unwrap()
            .tags()
            .iter()
            .collect::<Vec<_>>(),
        [11, 22, 33]
    );
    assert_eq!(
        after.balances().get(&Address::new_from_array([0x33; 32])),
        Some(99)
    );
    assert_eq!(after.labels().get(&256), Some("filled"));
    assert_eq!(after.note(), "upgraded-from-0.1.1");
    assert_eq!(
        after.attachment().iter().collect::<Vec<_>>(),
        [0xaa, 0xbb, 0xcc]
    );
    assert_eq!(after.memo(), Some("restored"));
    assert_eq!(
        after.limits(),
        Limits {
            enabled: false,
            limit: 7,
        }
    );

    // =========================================================================
    // 2. Historical v0.1.1-provenance descriptor & discriminator vectors
    //    (pinned verbatim from git tag `v0.1.1:verification/identity-vectors.json`)
    // =========================================================================
    #[blubber::schema(account, namespace = "test:state")]
    struct V011First {
        text: Str,
        count: u64,
        flag: bool,
    }
    #[blubber::schema(account, namespace = "test:state")]
    struct V011UnsignedMap {
        entries: Map<u16, Str>,
    }
    #[blubber::schema(account, namespace = "test:state")]
    struct V011SignedMap {
        entries: Map<i16, Str>,
    }
    #[blubber::schema(account, namespace = "test:state")]
    struct V011BoolMap {
        entries: Map<bool, u8>,
    }
    #[blubber::schema(account, namespace = "test:state")]
    struct V011RawMap {
        entries: Map<[u8; 2], Str>,
    }
    #[blubber::schema(account, namespace = "test:state")]
    struct V011Nested {
        items: List<Option<Str>>,
    }

    assert_eq!(
        V011First::WIRE_DESCRIPTOR_BYTES,
        unhex("01000000090900000002000000010000000300000000000000010000000000000000010000000501000000000000000000000000050000000108000000020000000001000000080000000100000003")
    );
    assert_eq!(
        V011First::DISCRIMINATOR,
        unhex("a90e6167da5206a5").as_slice()
    );

    assert_eq!(
        V011UnsignedMap::WIRE_DESCRIPTOR_BYTES,
        unhex("01000000090000000000000000010000000100000000000000010000000000000000110000000801060000000102000000000100000005")
    );
    assert_eq!(
        V011UnsignedMap::DISCRIMINATOR,
        unhex("3056107ffe75a690").as_slice()
    );

    assert_eq!(
        V011SignedMap::WIRE_DESCRIPTOR_BYTES,
        unhex("01000000090000000000000000010000000100000000000000010000000000000000110000000801060000000202000000000100000005")
    );
    assert_eq!(
        V011SignedMap::DISCRIMINATOR,
        unhex("c58624513d15cc10").as_slice()
    );

    assert_eq!(
        V011BoolMap::WIRE_DESCRIPTOR_BYTES,
        unhex("0100000009000000000000000001000000010000000000000001000000000000000015000000080106000000030100000000050000000101000000")
    );
    assert_eq!(
        V011BoolMap::DISCRIMINATOR,
        unhex("49f5f8bda21043fd").as_slice()
    );

    assert_eq!(
        V011RawMap::WIRE_DESCRIPTOR_BYTES,
        unhex("01000000090000000000000000010000000100000000000000010000000000000000110000000801060000000402000000000100000005")
    );
    assert_eq!(
        V011RawMap::DISCRIMINATOR,
        unhex("b330c2a216fe0e14").as_slice()
    );

    assert_eq!(
        V011Nested::WIRE_DESCRIPTOR_BYTES,
        unhex("010000000900000000000000000100000001000000000000000100000000000000000d00000007010700000006010100000005")
    );
    assert_eq!(
        V011Nested::DISCRIMINATOR,
        unhex("c030c48c392d863c").as_slice()
    );

    // =========================================================================
    // 3. Synthetic hand-constructed Format-1 byte fixtures paired with the
    //    historical v0.1.1-pinned discriminators above
    // =========================================================================
    // Synthetic Format-1 fixture for V011First: count=9, flag=true, text="hi"
    // Layout: disc(8) | used=23(4) | u64=9(8) | bool=1(1) | "hi"(2)
    let mut first_bytes = Vec::new();
    first_bytes.extend_from_slice(&unhex("a90e6167da5206a5"));
    first_bytes.extend_from_slice(&23u32.to_le_bytes());
    first_bytes.extend_from_slice(&9u64.to_le_bytes());
    first_bytes.push(1);
    first_bytes.extend_from_slice(b"hi");
    let f_read = V011First::load(&first_bytes)?;
    f_read.validate()?;
    assert_eq!(
        (f_read.count(), f_read.flag(), f_read.text()),
        (9, true, "hi")
    );
    first_bytes.resize(64, 0);
    {
        let mut store = SliceStore::new(&mut first_bytes);
        let mut edit = V011First::load_checked_mut(&mut store)?;
        edit.text_mut().set("hello-v02")?;
        edit.flag_mut().set(false)?;
        edit.commit()?;
    }
    let f_after = V011First::load(&first_bytes)?;
    assert_eq!(
        (f_after.count(), f_after.flag(), f_after.text()),
        (9, false, "hello-v02")
    );

    // Synthetic Format-1 fixture for V011SignedMap: {-5 => "neg", 2 => "pos"}
    // Signed i16 keys are big-endian with MSB flipped: -5 => 0x7ffb, 2 => 0x8002.
    // Indexed map layout: count=2(4) | (key0(2), end0=3(4)) | (key1(2), end1=6(4)) | "negpos"
    let mut smap_bytes = Vec::new();
    smap_bytes.extend_from_slice(&unhex("c58624513d15cc10"));
    smap_bytes.extend_from_slice(&34u32.to_le_bytes());
    smap_bytes.extend_from_slice(&2u32.to_le_bytes());
    smap_bytes.extend_from_slice(&((-5i16 as u16) ^ 0x8000).to_be_bytes());
    smap_bytes.extend_from_slice(&3u32.to_le_bytes());
    smap_bytes.extend_from_slice(&((2i16 as u16) ^ 0x8000).to_be_bytes());
    smap_bytes.extend_from_slice(&6u32.to_le_bytes());
    smap_bytes.extend_from_slice(b"negpos");
    let s_read = V011SignedMap::load(&smap_bytes)?;
    s_read.validate()?;
    assert_eq!(s_read.entries().get(&-5), Some("neg"));
    assert_eq!(s_read.entries().get(&2), Some("pos"));
    smap_bytes.resize(96, 0);
    {
        let mut store = SliceStore::new(&mut smap_bytes);
        let mut edit = V011SignedMap::load_checked_mut(&mut store)?;
        edit.entries_mut().insert(0, "zero")?;
        edit.commit()?;
    }
    let s_after = V011SignedMap::load(&smap_bytes)?;
    assert_eq!(
        s_after.entries().iter().collect::<Vec<_>>(),
        [(-5, "neg"), (0, "zero"), (2, "pos")]
    );

    // Synthetic Format-1 fixture for V011Nested: List<Option<Str>> = [None, Some(""), Some("λ")]
    // Indexed list layout: count=3(4) | end0=1(4) | end1=2(4) | [0] | [1] | [1, 0xce, 0xbb]
    let mut nested_bytes = Vec::new();
    nested_bytes.extend_from_slice(&unhex("c030c48c392d863c"));
    nested_bytes.extend_from_slice(&29u32.to_le_bytes());
    nested_bytes.extend_from_slice(&3u32.to_le_bytes());
    nested_bytes.extend_from_slice(&1u32.to_le_bytes());
    nested_bytes.extend_from_slice(&2u32.to_le_bytes());
    nested_bytes.extend_from_slice(&[0, 1, 1, 0xce, 0xbb]);
    let n_read = V011Nested::load(&nested_bytes)?;
    n_read.validate()?;
    assert_eq!(
        n_read.items().iter().collect::<Vec<_>>(),
        [None, Some(""), Some("λ")]
    );
    nested_bytes.resize(64, 0);
    {
        let mut store = SliceStore::new(&mut nested_bytes);
        let mut edit = V011Nested::load_checked_mut(&mut store)?;
        edit.items_mut().push(Some("v02"))?;
        edit.commit()?;
    }
    let n_after = V011Nested::load(&nested_bytes)?;
    assert_eq!(
        n_after.items().iter().collect::<Vec<_>>(),
        [None, Some(""), Some("λ"), Some("v02")]
    );

    // Synthetic Format-1 fixture for V011UnsignedMap: {1 => "a", 500 => "b"} (u16 keys BE)
    let mut umap_bytes = Vec::new();
    umap_bytes.extend_from_slice(&unhex("3056107ffe75a690"));
    umap_bytes.extend_from_slice(&30u32.to_le_bytes());
    umap_bytes.extend_from_slice(&2u32.to_le_bytes());
    umap_bytes.extend_from_slice(&1u16.to_be_bytes());
    umap_bytes.extend_from_slice(&1u32.to_le_bytes());
    umap_bytes.extend_from_slice(&500u16.to_be_bytes());
    umap_bytes.extend_from_slice(&2u32.to_le_bytes());
    umap_bytes.extend_from_slice(b"ab");
    let u_read = V011UnsignedMap::load(&umap_bytes)?;
    u_read.validate()?;
    assert_eq!(
        u_read.entries().iter().collect::<Vec<_>>(),
        [(1, "a"), (500, "b")]
    );

    // Synthetic Format-1 fixture for V011BoolMap: {false => 10, true => 20} (fixed-stride map)
    let mut bmap_bytes = Vec::new();
    bmap_bytes.extend_from_slice(&unhex("49f5f8bda21043fd"));
    bmap_bytes.extend_from_slice(&20u32.to_le_bytes());
    bmap_bytes.extend_from_slice(&2u32.to_le_bytes());
    bmap_bytes.extend_from_slice(&[0, 10, 1, 20]);
    let b_read = V011BoolMap::load(&bmap_bytes)?;
    b_read.validate()?;
    assert_eq!(
        b_read.entries().iter().collect::<Vec<_>>(),
        [(false, 10), (true, 20)]
    );

    // Synthetic Format-1 fixture for V011RawMap: {[0, 1] => "x", [1, 0] => "y"}
    let mut rmap_bytes = Vec::new();
    rmap_bytes.extend_from_slice(&unhex("b330c2a216fe0e14"));
    rmap_bytes.extend_from_slice(&30u32.to_le_bytes());
    rmap_bytes.extend_from_slice(&2u32.to_le_bytes());
    rmap_bytes.extend_from_slice(&[0, 1]);
    rmap_bytes.extend_from_slice(&1u32.to_le_bytes());
    rmap_bytes.extend_from_slice(&[1, 0]);
    rmap_bytes.extend_from_slice(&2u32.to_le_bytes());
    rmap_bytes.extend_from_slice(b"xy");
    let r_read = V011RawMap::load(&rmap_bytes)?;
    r_read.validate()?;
    assert_eq!(
        r_read.entries().iter().collect::<Vec<_>>(),
        [([0, 1], "x"), ([1, 0], "y")]
    );
    Ok(())
}
