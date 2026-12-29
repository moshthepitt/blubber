//! Paths, ancestor directory/chunk runs, depth-0 dispatcher, and [`VarRegion`].

use blubber_core::chunked_list::{
    self, CHUNK_COUNT_MASK, DEFAULT_CHUNK_SIZE, NARROW_PAYLOAD_LIMIT, WIDE_CHUNK_FLAG,
};
use blubber_core::splice::{
    patch_dir_runs, preflight_dir_runs, splice_region, splice_reserve, CountPatch, DirRun,
};
use blubber_core::{checked_u32, move_bytes, Error, ErrorKind as K, Result, Span, MAX_DEPTH};

use crate::codecs::exact_len_error;
use crate::schema::Schema;

use super::fields::check_add_u32;
use super::record::RecordRegion;
use super::{err, err_at, rebase_var_err, sp, spare_of, struct_var_span, u16le, u32le};

const MAX_RUNS: usize = MAX_DEPTH * 2 + 1;

#[derive(Clone, Copy, Debug)]
pub(crate) enum AncestorRun {
    Dir {
        offset: u32,
        count: u32,
        payload_tail: u32,
        stride_flags: u16,
    },
    Chunk {
        list_start: u32,
        list_tail: u32,
        chunk_idx: u32,
        local_idx: u8,
        dir_shift: i8,
    },
}

const EMPTY_ANC: AncestorRun = AncestorRun::Dir {
    offset: 0,
    count: 0,
    payload_tail: 0,
    stride_flags: 4,
};
const EMPTY_DR: DirRun = DirRun {
    offset: 0,
    count: 0,
    stride: 4,
    payload_len: 0,
    check_monotone: false,
    is_u16: false,
};

impl AncestorRun {
    pub(crate) fn new_dir(
        offset: u32,
        count: u32,
        stride: u32,
        payload_tail: u32,
        mono: bool,
    ) -> Result<Self> {
        if !(4..=0x7FFF).contains(&stride) {
            return Err(err(K::InvalidSchema));
        }
        Ok(Self::Dir {
            offset,
            count,
            payload_tail,
            stride_flags: (stride as u16) | if mono { 0x8000 } else { 0 },
        })
    }

    pub(crate) const fn new_chunk(
        list_start: u32,
        list_tail: u32,
        chunk_idx: u32,
        local_idx: u16,
    ) -> Self {
        Self::Chunk {
            list_start,
            list_tail,
            chunk_idx,
            local_idx: local_idx as u8,
            dir_shift: 0,
        }
    }

    fn shift_offset(&mut self, delta: i64) {
        match self {
            Self::Dir {
                offset,
                payload_tail,
                ..
            } => {
                *offset = ((*offset as i64) + delta) as u32;
                *payload_tail = ((*payload_tail as i64) + delta) as u32;
            }
            Self::Chunk { list_start, .. } => {
                *list_start = ((*list_start as i64) + delta) as u32;
            }
        }
    }

    fn add_dir_shift(&mut self, delta: i32) {
        if let Self::Chunk { dir_shift, .. } = self {
            *dir_shift = (*dir_shift as i32 + delta) as i8;
        }
    }
}

type CollectChunkRunsFn =
    fn(&[u8], u32, u32, u32, u32, u8, bool) -> Result<(Option<DirRun>, Option<DirRun>)>;
type SpliceReserveChunkedFn =
    fn(&mut VarRegion<'_>, Span, u32, Option<CountPatch>, Option<DirRun>) -> Result<Span>;

/// Cold vtable attached ONLY by [`VarRegion::descend_chunk`] so programs without chunked
/// nested `at_mut` dead-code-eliminate all chunk widen/demote logic (~20 KB of SBF `.text`).
struct ChunkOps {
    collect_chunk_runs: CollectChunkRunsFn,
    splice_reserve: SpliceReserveChunkedFn,
    preflight_demote: fn(&VarRegion<'_>, i64, u32) -> Result<()>,
    growable_spare: fn(&VarRegion<'_>, u32) -> Result<u32>,
    commit_growable: fn(&mut VarRegion<'_>, u32, u32, u32, u32, u32, u32) -> Result<()>,
}

static CHUNK_OPS: ChunkOps = ChunkOps {
    collect_chunk_runs: collect_chunk_runs_impl,
    splice_reserve: |r, t, rl, cp, ex| r.splice_reserve_chunked(t, rl, cp, ex),
    preflight_demote: |r, shrink_delta, lim| {
        r.preflight_demote_chunks_for_shrink(shrink_delta, lim)
    },
    growable_spare: |r, spare| r.growable_op_spare_limit(spare),
    commit_growable: |r, s_start, old, new, suffix, parked, cap| {
        r.commit_growable_with_chunk_widen(s_start, old, new, suffix, parked, cap)
    },
};

#[inline(always)]
fn chunk_slot(
    anc: Option<&Option<[AncestorRun; MAX_DEPTH]>>,
    k: usize,
) -> Result<Option<(u32, u32, u32, u8)>> {
    let slots = anc
        .and_then(|o| o.as_ref())
        .ok_or_else(|| err(K::InvalidSchema))?;
    Ok(match slots[k] {
        AncestorRun::Chunk {
            list_start,
            list_tail,
            chunk_idx,
            local_idx,
            ..
        } => Some((list_start, list_tail, chunk_idx, local_idx)),
        AncestorRun::Dir { .. } => None,
    })
}

#[derive(Clone, Copy)]
struct ChunkAncInfo {
    list_start: u32,
    list_end: u32,
    abs_chunk_start: u32,
    n_items: u16,
    wide: bool,
    dir_bytes: u32,
    payload_len: u32,
    outer_run: Option<DirRun>,
    inner_run: Option<DirRun>,
}

fn read_chunk_anc_info(
    var: &[u8],
    vu: u32,
    list_start: u32,
    list_tail: u32,
    chunk_idx: u32,
    local_idx: u8,
    check_canonical_wide: bool,
) -> Result<ChunkAncInfo> {
    let local_idx = local_idx as u16;
    let list_end = vu
        .checked_sub(list_tail)
        .ok_or_else(|| err_at(K::InvalidBoundary, list_start))?;
    if list_start > list_end || (list_end as usize) > var.len() || list_end - list_start < 8 {
        return Err(err_at(K::InvalidBoundary, list_start));
    }
    let count = u32le(var, list_start as usize);
    let chunk_count = u32le(var, (list_start + 4) as usize);
    if count == 0 || chunk_count == 0 || chunk_idx >= chunk_count {
        return Err(err_at(K::InvalidBoundary, list_start + 4));
    }
    let outer_entries = chunk_count - 1;
    let outer_bytes = outer_entries
        .checked_mul(8)
        .ok_or_else(|| err_at(K::ArithmeticOverflow, list_start + 4))?;
    let chunks_base_rel = 8u32
        .checked_add(outer_bytes)
        .ok_or_else(|| err_at(K::ArithmeticOverflow, list_start + 4))?;
    let list_len = list_end - list_start;
    if chunks_base_rel > list_len {
        return Err(err_at(K::Truncated, list_start + 4));
    }
    let total_chunks_len = list_len - chunks_base_rel;
    let rel_start = if chunk_idx == 0 {
        0u32
    } else {
        u32le(var, (list_start + 8 + (chunk_idx - 1) * 8 + 4) as usize)
    };
    let rel_end = if chunk_idx == outer_entries {
        total_chunks_len
    } else {
        u32le(var, (list_start + 8 + chunk_idx * 8 + 4) as usize)
    };
    if rel_start >= rel_end || rel_end > total_chunks_len {
        return Err(err_at(K::InvalidBoundary, list_start + 8));
    }
    let abs_chunk_start = list_start + chunks_base_rel + rel_start;
    let abs_chunk_end = list_start + chunks_base_rel + rel_end;
    let chunk_len = abs_chunk_end - abs_chunk_start;
    if chunk_len < 2 {
        return Err(err_at(K::InvalidBoundary, abs_chunk_start));
    }
    let hdr = u16le(var, abs_chunk_start as usize);
    let n_items = hdr & CHUNK_COUNT_MASK;
    let wide = (hdr & WIDE_CHUNK_FLAG) != 0;
    if n_items == 0 || n_items > DEFAULT_CHUNK_SIZE || local_idx >= n_items {
        return Err(err_at(K::InvalidBoundary, abs_chunk_start));
    }
    let dir_bytes = 2 + ((n_items - 1) as u32) * if wide { 4 } else { 2 };
    if dir_bytes > chunk_len {
        return Err(err_at(K::Truncated, abs_chunk_start));
    }
    let payload_len = chunk_len - dir_bytes;
    if check_canonical_wide && wide != (payload_len > NARROW_PAYLOAD_LIMIT) {
        return Err(err_at(K::InvalidBoundary, abs_chunk_start));
    }
    let outer_run = (chunk_idx < outer_entries).then(|| {
        DirRun::new_u32(
            list_start + 8 + chunk_idx * 8 + 4,
            outer_entries - chunk_idx,
            8,
            total_chunks_len,
            true,
        )
    });
    let inner_run = (local_idx + 1 < n_items).then(|| {
        let rem = (n_items - 1 - local_idx) as u32;
        if wide {
            DirRun::new_u32(
                abs_chunk_start + 2 + (local_idx as u32) * 4,
                rem,
                4,
                payload_len,
                true,
            )
        } else {
            DirRun::new_u16(
                abs_chunk_start + 2 + (local_idx as u32) * 2,
                rem,
                payload_len,
                true,
            )
        }
    });
    Ok(ChunkAncInfo {
        list_start,
        list_end,
        abs_chunk_start,
        n_items,
        wide,
        dir_bytes,
        payload_len,
        outer_run,
        inner_run,
    })
}

fn collect_chunk_runs_impl(
    var: &[u8],
    vu: u32,
    list_start: u32,
    list_tail: u32,
    chunk_idx: u32,
    local_idx: u8,
    check_canonical_wide: bool,
) -> Result<(Option<DirRun>, Option<DirRun>)> {
    let info = read_chunk_anc_info(
        var,
        vu,
        list_start,
        list_tail,
        chunk_idx,
        local_idx,
        check_canonical_wide,
    )?;
    Ok((info.outer_run, info.inner_run))
}

#[allow(clippy::too_many_arguments)]
fn collect_runs_prefix(
    var: &[u8],
    vu: u32,
    slots: &[AncestorRun],
    chunk_ops: Option<&'static ChunkOps>,
    check_canonical_wide: bool,
    skip_chunk_inner: Option<&[bool; MAX_DEPTH]>,
    extra: Option<DirRun>,
    out: &mut [DirRun; MAX_RUNS],
) -> Result<usize> {
    let mut n = 0usize;
    for (idx, slot) in slots.iter().enumerate() {
        match *slot {
            AncestorRun::Dir {
                offset,
                count,
                payload_tail,
                stride_flags,
            } => {
                let payload_len = vu
                    .checked_sub(payload_tail)
                    .ok_or_else(|| err_at(K::InvalidBoundary, offset))?;
                if n >= out.len() {
                    return Err(err(K::DepthExceeded));
                }
                out[n] = DirRun::new_u32(
                    offset,
                    count,
                    (stride_flags & 0x7FFF) as u32,
                    payload_len,
                    (stride_flags & 0x8000) != 0,
                );
                n += 1;
            }
            AncestorRun::Chunk {
                list_start,
                list_tail,
                chunk_idx,
                local_idx,
                ..
            } => {
                let ops = chunk_ops.ok_or_else(|| err(K::InvalidSchema))?;
                let (outer_run, inner_run) = (ops.collect_chunk_runs)(
                    var,
                    vu,
                    list_start,
                    list_tail,
                    chunk_idx,
                    local_idx,
                    check_canonical_wide,
                )?;
                if let Some(r) = outer_run {
                    if n >= out.len() {
                        return Err(err(K::DepthExceeded));
                    }
                    out[n] = r;
                    n += 1;
                }
                let skip_inner = skip_chunk_inner.is_some_and(|s| s[idx]);
                if !skip_inner {
                    if let Some(r) = inner_run {
                        if n >= out.len() {
                            return Err(err(K::DepthExceeded));
                        }
                        out[n] = r;
                        n += 1;
                    }
                }
            }
        }
    }
    if let Some(ex) = extra {
        if n >= out.len() {
            return Err(err(K::DepthExceeded));
        }
        out[n] = ex;
        n += 1;
    }
    Ok(n)
}

/// Lazily initialized ancestor directory-run scratchpad for standalone nested [`VarRegion`]s.
#[derive(Default)]
pub struct AncestorScratch(Option<[AncestorRun; MAX_DEPTH]>);
impl AncestorScratch {
    /// Creates an empty scratchpad with zero array initialization.
    pub const fn new() -> Self {
        Self(None)
    }
}

#[derive(Clone, Copy, Debug)]
enum VarPath {
    Root {
        ord: u16,
        count: u16,
    },
    Span {
        start: u32,
        tail: u32,
    },
    Nested {
        start: u32,
        tail: u32,
        seen_shift: i16,
        depth: u8,
    },
}

fn struct_anc_run(
    vs: u32,
    ord: u16,
    vc: u16,
    end: u32,
    vu: u32,
    fb: u32,
) -> Result<Option<AncestorRun>> {
    if ord + 1 >= vc {
        return Ok(None);
    }
    let plen = end
        .checked_sub(vs + ((vc - 1) as u32) * 4)
        .ok_or_else(|| err_at(K::Truncated, fb + end))?;
    Ok(Some(AncestorRun::new_dir(
        vs + (ord as u32) * 4,
        (vc - 1 - ord) as u32,
        4,
        vu - plen,
        true,
    )?))
}

#[inline(never)]
fn push_ancestor(
    anc: &mut Option<&mut Option<[AncestorRun; MAX_DEPTH]>>,
    i: usize,
    r: AncestorRun,
) -> Result<()> {
    if i >= MAX_DEPTH {
        return Err(err(K::DepthExceeded));
    }
    anc.as_deref_mut()
        .ok_or_else(|| err(K::DepthExceeded))?
        .get_or_insert([EMPTY_ANC; MAX_DEPTH])[i] = r;
    Ok(())
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn dispatch_nested<R>(
    var: &mut [u8],
    used_len: &mut u32,
    fb: u32,
    depth: u8,
    anc: Option<&Option<[AncestorRun; MAX_DEPTH]>>,
    chunk_ops: Option<&'static ChunkOps>,
    check_canonical_wide: bool,
    extra: Option<DirRun>,
    f: impl FnOnce(&mut [u8], &mut u32, u32, &[DirRun]) -> Result<R>,
) -> Result<R> {
    let vu = (*used_len).wrapping_sub(fb);
    let mut out = [EMPTY_DR; MAX_RUNS];
    let slots = anc
        .and_then(|o| o.as_ref())
        .ok_or_else(|| err(K::InvalidSchema))?;
    let n = collect_runs_prefix(
        var,
        vu,
        &slots[..depth as usize],
        chunk_ops,
        check_canonical_wide,
        None,
        extra,
        &mut out,
    )?;
    f(var, used_len, fb, &out[..n])
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn dispatch_nested_ref<R>(
    var: &[u8],
    vu: u32,
    depth: u8,
    anc: Option<&Option<[AncestorRun; MAX_DEPTH]>>,
    chunk_ops: Option<&'static ChunkOps>,
    skip_chunk_inner: Option<&[bool; MAX_DEPTH]>,
    extra: Option<DirRun>,
    f: impl FnOnce(&[DirRun]) -> Result<R>,
) -> Result<R> {
    let mut out = [EMPTY_DR; MAX_RUNS];
    let slots = anc
        .and_then(|o| o.as_ref())
        .ok_or_else(|| err(K::InvalidSchema))?;
    let n = collect_runs_prefix(
        var,
        vu,
        &slots[..depth as usize],
        chunk_ops,
        true,
        skip_chunk_inner,
        extra,
        &mut out,
    )?;
    f(&out[..n])
}

fn rotate_suffix(buf: &mut [u8], end: usize, used: usize, parked: usize, park: bool) {
    if parked >= used {
        let (l, r) = buf.split_at_mut(parked);
        l[end..used].swap_with_slice(r);
    } else {
        let (spare, tail) = (buf.len() - used, &mut buf[end..]);
        if park {
            tail.reverse();
        }
        tail[..spare].reverse();
        tail[spare..].reverse();
        if !park {
            tail.reverse();
        }
    }
}

/// Covariant, reborrowable cursor over a variable-length region inside an account buffer.
pub struct VarRegion<'a> {
    pub(crate) var: &'a mut [u8],
    pub(crate) used_len: &'a mut u32,
    pub(crate) fixed_base: u32,
    ancestors: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
    path: VarPath,
    chunk_ops: Option<&'static ChunkOps>,
}

impl<'a> VarRegion<'a> {
    #[inline(always)]
    fn mk(
        var: &'a mut [u8],
        used_len: &'a mut u32,
        fixed_base: u32,
        ancestors: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
        path: VarPath,
        chunk_ops: Option<&'static ChunkOps>,
    ) -> Self {
        Self {
            var,
            used_len,
            fixed_base,
            ancestors,
            path,
            chunk_ops,
        }
    }
    #[inline(always)]
    pub(super) fn from_root(
        var: &'a mut [u8],
        used_len: &'a mut u32,
        fixed_base: u32,
        ancestors: &'a mut Option<[AncestorRun; MAX_DEPTH]>,
        ord: u16,
        count: u16,
    ) -> Self {
        Self::mk(
            var,
            used_len,
            fixed_base,
            Some(ancestors),
            VarPath::Root { ord, count },
            None,
        )
    }
    fn standalone_inner(
        b: &'a mut [u8],
        used: &'a mut u32,
        start: u32,
        end: u32,
        anc: Option<&'a mut Option<[AncestorRun; MAX_DEPTH]>>,
    ) -> Result<Self> {
        if (*used as usize) > b.len() {
            return Err(err_at(K::UsedLength, 0));
        }
        if start > end || end > *used {
            return Err(err_at(K::InvalidBoundary, start));
        }
        Ok(Self::mk(
            b,
            used,
            0,
            anc,
            VarPath::Span {
                start,
                tail: *used - end,
            },
            None,
        ))
    }
    /// Creates a standalone cursor referencing `[start..end)` inside `bytes`.
    pub fn standalone(b: &'a mut [u8], used: &'a mut u32, start: u32, end: u32) -> Result<Self> {
        Self::standalone_inner(b, used, start, end, None)
    }
    /// Creates a standalone cursor covering `[0..*used_len)` with an ancestor scratchpad.
    pub fn standalone_with_scratch(
        b: &'a mut [u8],
        used: &'a mut u32,
        sc: &'a mut AncestorScratch,
    ) -> Result<Self> {
        let end = *used;
        Self::standalone_inner(b, used, 0, end, Some(&mut sc.0))
    }
    /// Creates a standalone cursor covering the full active slice `[0..*used_len)`.
    pub fn standalone_full(b: &'a mut [u8], used: &'a mut u32) -> Result<Self> {
        let end = *used;
        Self::standalone_inner(b, used, 0, end, None)
    }
    /// Reborrows this region cursor for a shorter lifetime with zero stack copies.
    #[inline(always)]
    pub fn rb(&mut self) -> VarRegion<'_> {
        VarRegion::mk(
            &mut *self.var,
            &mut *self.used_len,
            self.fixed_base,
            self.ancestors.as_deref_mut(),
            self.path,
            self.chunk_ops,
        )
    }
    /// Returns the current active account byte length.
    #[inline(always)]
    pub fn used_len(&self) -> u32 {
        *self.used_len
    }
    #[inline(always)]
    pub(crate) fn var_used(&self) -> u32 {
        (*self.used_len).wrapping_sub(self.fixed_base)
    }
    /// Returns unused spare bytes available for in-place growth.
    #[inline(always)]
    pub fn spare_len(&self) -> u32 {
        spare_of(self.var.len(), self.var_used())
    }
    #[inline(always)]
    pub(crate) fn active_var(&self) -> &[u8] {
        &self.var[..self.var_used() as usize]
    }
    #[inline(always)]
    fn sum_dir_shift(&self, depth: u8) -> i16 {
        if self.chunk_ops.is_none() {
            return 0;
        }
        let Some(slots) = self.ancestors.as_deref().and_then(|o| o.as_ref()) else {
            return 0;
        };
        let mut sum = 0i16;
        let mut i = 0usize;
        while i < depth as usize {
            if let AncestorRun::Chunk { dir_shift, .. } = slots[i] {
                sum += dir_shift as i16;
            }
            i += 1;
        }
        sum
    }
    #[inline(always)]
    pub(super) fn live_shift(&self) -> i16 {
        match self.path {
            VarPath::Nested { depth, .. } if self.chunk_ops.is_some() => self.sum_dir_shift(depth),
            _ => 0,
        }
    }
    /// Resolves this cursor's current `var`-relative byte span.
    #[inline(always)]
    pub fn span(&self) -> Result<Span> {
        if let VarPath::Root { ord: 0, count: 1 } = self.path {
            return Ok(sp(0, self.var_used()));
        }
        self.span_slow()
    }

    #[inline(never)]
    fn span_slow(&self) -> Result<Span> {
        let vu = self.var_used();
        let res = match self.path {
            VarPath::Root { ord: 0, count: 1 } => Ok(sp(0, vu)),
            VarPath::Root { ord, count } => struct_var_span(self.active_var(), ord, count),
            VarPath::Span { start, tail } => {
                let end = vu
                    .checked_sub(tail)
                    .ok_or_else(|| err_at(K::Truncated, start))?;
                if start > end || end > vu {
                    Err(err_at(K::InvalidBoundary, start))
                } else {
                    Ok(sp(start, end))
                }
            }
            VarPath::Nested {
                start,
                tail,
                seen_shift,
                depth,
            } => {
                let live_s = if self.chunk_ops.is_some() {
                    let s = (start as i64) + ((self.sum_dir_shift(depth) - seen_shift) as i64);
                    if s < 0 || s > vu as i64 {
                        return Err(rebase_var_err(
                            err_at(K::InvalidBoundary, start),
                            self.fixed_base,
                        ));
                    }
                    s as u32
                } else {
                    start
                };
                let end = vu
                    .checked_sub(tail)
                    .ok_or_else(|| err_at(K::Truncated, live_s))?;
                if live_s > end || end > vu {
                    Err(err_at(K::InvalidBoundary, live_s))
                } else {
                    Ok(sp(live_s, end))
                }
            }
        };
        res.map_err(|e| rebase_var_err(e, self.fixed_base))
    }
    /// Returns this cursor's current account-relative start byte offset.
    #[inline(always)]
    pub fn base_offset(&self) -> Result<u32> {
        check_add_u32(self.fixed_base, self.span()?.start)
    }
    /// Borrows the current bytes stored in this region.
    #[inline(always)]
    pub fn read_bytes(&self) -> Result<&[u8]> {
        let s = self.span()?;
        Ok(&self.active_var()[s.start as usize..s.end as usize])
    }
    #[inline(always)]
    pub(super) fn into_exact_mut_slice(self, exp: u32) -> Result<&'a mut [u8]> {
        let s = self.span()?;
        let act = s.end.wrapping_sub(s.start);
        if act != exp {
            return Err(exact_len_error(act as usize, exp as usize)
                .rebase(check_add_u32(self.fixed_base, s.start)?));
        }
        Ok(&mut self.var[s.start as usize..s.end as usize])
    }

    #[inline(always)]
    fn has_no_runs(&self, ex: Option<DirRun>) -> bool {
        ex.is_none()
            && match self.path {
                VarPath::Root { ord, count } => count > 0 && ord.wrapping_add(1) == count,
                VarPath::Span { .. } => true,
                VarPath::Nested { .. } => false,
            }
    }

    /// Tight zero-run byte splice calling Verus-verified `blubber_core::move_bytes` directly.
    #[inline(never)]
    fn try_zero_run_reserve(&mut self, t: Span, rl: u32, cp: Option<CountPatch>) -> Result<Span> {
        let fb = self.fixed_base;
        let old_used = *self.used_len;
        if old_used < fb || self.var.len() > u32::MAX as usize {
            return Err(err_at(K::UsedLength, 8));
        }
        let vu = old_used.wrapping_sub(fb);
        if (vu as usize) > self.var.len() || t.start > t.end || t.end > vu {
            return Err(err_at(K::InvalidBoundary, fb.saturating_add(t.start)));
        }
        let old_len = t.end.wrapping_sub(t.start);
        let new_end = check_add_u32(t.start, rl)?;
        let new_vu = check_add_u32(vu.wrapping_sub(old_len), rl)?;
        let new_used = check_add_u32(fb, new_vu)?;
        if (new_vu as usize) > self.var.len() {
            return Err(err_at(K::Capacity, new_used));
        }
        if let Some(c) = cp {
            let ce = check_add_u32(c.offset, 4)?;
            if ce > t.start {
                return Err(err_at(K::InvalidBoundary, fb.saturating_add(c.offset)));
            }
        }
        if t.end < vu && new_end != t.end {
            move_bytes(self.var, sp(t.end, vu), new_end).map_err(|e| rebase_var_err(e, fb))?;
        }
        if let Some(c) = cp {
            let off = c.offset as usize;
            self.var[off..off.wrapping_add(4)].copy_from_slice(&c.new_count.to_le_bytes());
        }
        *self.used_len = new_used;
        Ok(sp(t.start, new_end))
    }

    #[inline(always)]
    fn with_runs<R>(
        &mut self,
        check_canonical_wide: bool,
        ex: Option<DirRun>,
        f: impl FnOnce(&mut [u8], &mut u32, u32, &[DirRun]) -> Result<R>,
    ) -> Result<R> {
        let fb = self.fixed_base;
        let res = match self.path {
            VarPath::Root { ord, count } => {
                if count == 0 || ord >= count {
                    return Err(err(K::InvalidSchema));
                }
                let vu = self.var_used();
                let root = if ord + 1 >= count {
                    None
                } else {
                    let db = ((count - 1) as u32) * 4;
                    let plen = vu.checked_sub(db).ok_or_else(|| err_at(K::Truncated, vu))?;
                    Some(DirRun::new_u32(
                        (ord as u32) * 4,
                        (count - 1 - ord) as u32,
                        4,
                        plen,
                        true,
                    ))
                };
                match (root, ex) {
                    (None, None) => f(self.var, self.used_len, fb, &[]),
                    (Some(r), None) | (None, Some(r)) => f(self.var, self.used_len, fb, &[r]),
                    (Some(r), Some(e)) => f(self.var, self.used_len, fb, &[r, e]),
                }
            }
            VarPath::Span { .. } => match ex {
                None => f(self.var, self.used_len, fb, &[]),
                Some(r) => f(self.var, self.used_len, fb, &[r]),
            },
            VarPath::Nested { depth, .. } => dispatch_nested(
                self.var,
                self.used_len,
                fb,
                depth,
                self.ancestors.as_deref(),
                self.chunk_ops,
                check_canonical_wide,
                ex,
                f,
            ),
        };
        res.map_err(|e| rebase_var_err(e, fb))
    }

    /// Cold path: promotes narrow chunk ancestors that would cross `32_767 B` before a growing splice.
    /// Returns the total byte shift applied to `t` / `cp` / `ex` (zero bytes written on `Err`!).
    #[cold]
    #[inline(never)]
    fn pre_widen_chunks_for_growth(
        &mut self,
        delta: u32,
        t: Span,
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<u32> {
        let VarPath::Nested { depth, .. } = self.path else {
            return Ok(0);
        };
        let d = depth as usize;
        let fb = self.fixed_base;
        let vu = self.var_used();
        if self.var.len() > u32::MAX as usize || t.start > t.end || t.end > vu {
            return Err(err_at(K::InvalidBoundary, fb.saturating_add(t.start)));
        }

        // Pass 1 (bottom-up): determine exact set of chunks needing promotion and exact per-level deltas!
        let mut need = [false; MAX_DEPTH];
        let mut dir_g = [0u32; MAX_DEPTH];
        let mut inner_delta = [0u32; MAX_DEPTH];
        let mut outer_delta = [0u32; MAX_DEPTH];
        let mut running_delta = delta;
        let mut total_growth = 0u32;
        for k in (0..d).rev() {
            inner_delta[k] = running_delta;
            if let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            {
                let info = read_chunk_anc_info(
                    self.var, vu, list_start, list_tail, chunk_idx, local_idx, true,
                )
                .map_err(|e| rebase_var_err(e, fb))?;
                if !info.wide
                    && (info.payload_len as u64) + (running_delta as u64)
                        > NARROW_PAYLOAD_LIMIT as u64
                {
                    let dg = chunked_list::preflight_widen_chunk(
                        &self.var[info.list_start as usize..info.list_end as usize],
                        info.list_end - info.list_start,
                        DEFAULT_CHUNK_SIZE,
                        chunk_idx,
                    )
                    .map_err(|e| e.rebase(fb + info.list_start))?;
                    need[k] = true;
                    dir_g[k] = dg;
                    running_delta = check_add_u32(running_delta, dg)?;
                    total_growth = check_add_u32(total_growth, dg)?;
                }
            }
            outer_delta[k] = running_delta;
        }
        if !need[..d].iter().any(|&x| x) {
            return Ok(0);
        }

        // Preflight total capacity (total_growth + delta), global non-overlap + cp disjointness,
        // and each individual non-widening run with its EXACT level delta (zero false positives!).
        let final_vu = check_add_u32(vu, running_delta)?;
        let final_used = check_add_u32(fb, final_vu)?;
        if (final_vu as usize) > self.var.len() {
            return Err(err_at(K::Capacity, final_used));
        }
        dispatch_nested_ref(
            self.var,
            vu,
            depth,
            self.ancestors.as_deref(),
            self.chunk_ops,
            Some(&need),
            ex,
            |runs| preflight_dir_runs(self.var, runs, 0, t.start, cp),
        )
        .map_err(|e| rebase_var_err(e, fb))?;
        {
            let slots = self
                .ancestors
                .as_deref()
                .and_then(|o| o.as_ref())
                .ok_or_else(|| err(K::InvalidSchema))?;
            for k in 0..d {
                match slots[k] {
                    AncestorRun::Dir {
                        offset,
                        count,
                        payload_tail,
                        stride_flags,
                    } => {
                        let payload_len = vu.checked_sub(payload_tail).ok_or_else(|| {
                            rebase_var_err(err_at(K::InvalidBoundary, offset), fb)
                        })?;
                        let r = DirRun::new_u32(
                            offset,
                            count,
                            (stride_flags & 0x7FFF) as u32,
                            payload_len,
                            (stride_flags & 0x8000) != 0,
                        );
                        preflight_dir_runs(self.var, &[r], inner_delta[k] as i64, t.start, None)
                            .map_err(|e| rebase_var_err(e, fb))?;
                    }
                    AncestorRun::Chunk {
                        list_start,
                        list_tail,
                        chunk_idx,
                        local_idx,
                        ..
                    } => {
                        let info = read_chunk_anc_info(
                            self.var, vu, list_start, list_tail, chunk_idx, local_idx, true,
                        )
                        .map_err(|e| rebase_var_err(e, fb))?;
                        if let Some(or) = info.outer_run {
                            preflight_dir_runs(
                                self.var,
                                &[or],
                                outer_delta[k] as i64,
                                t.start,
                                None,
                            )
                            .map_err(|e| rebase_var_err(e, fb))?;
                        }
                        if !need[k] {
                            if let Some(ir) = info.inner_run {
                                preflight_dir_runs(
                                    self.var,
                                    &[ir],
                                    inner_delta[k] as i64,
                                    t.start,
                                    None,
                                )
                                .map_err(|e| rebase_var_err(e, fb))?;
                            }
                        }
                    }
                }
            }
            if let Some(er) = ex {
                preflight_dir_runs(self.var, &[er], delta as i64, t.start, None)
                    .map_err(|e| rebase_var_err(e, fb))?;
            }
        }

        // Pass 2 (top-down): widen each needed chunk using Verus-verified `widen_chunk_in_place`.
        let mut shifted = 0u32;
        for k in 0..d {
            if !need[k] {
                continue;
            }
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let cur_vu = self.var_used();
            let info = read_chunk_anc_info(
                self.var, cur_vu, list_start, list_tail, chunk_idx, local_idx, true,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            let dg = dir_g[k];
            let old_list_len = info.list_end - info.list_start;

            if dg > 0 {
                let mut runs_buf = [EMPTY_DR; MAX_RUNS];
                let rn = {
                    let slots = self
                        .ancestors
                        .as_deref()
                        .and_then(|o| o.as_ref())
                        .ok_or_else(|| err(K::InvalidSchema))?;
                    collect_runs_prefix(
                        self.var,
                        cur_vu,
                        &slots[..k],
                        self.chunk_ops,
                        false,
                        None,
                        None,
                        &mut runs_buf,
                    )
                    .map_err(|e| rebase_var_err(e, fb))?
                };
                splice_reserve(
                    self.used_len,
                    fb,
                    self.var,
                    sp(info.list_end, info.list_end),
                    dg,
                    None,
                    &runs_buf[..rn],
                )
                .map_err(|e| rebase_var_err(e, fb))?;
            }

            let list_slice_end = (info.list_end + dg) as usize;
            let _ = chunked_list::widen_chunk_in_place(
                &mut self.var[info.list_start as usize..list_slice_end],
                old_list_len,
                DEFAULT_CHUNK_SIZE,
                chunk_idx,
            )
            .map_err(|e| e.rebase(fb + info.list_start))?;

            if dg > 0 {
                shifted += dg;
                if let Some(Some(slots)) = self.ancestors.as_deref_mut() {
                    slots[k].add_dir_shift(dg as i32);
                    for slot in &mut slots[k + 1..d] {
                        slot.shift_offset(dg as i64);
                    }
                }
            }
        }
        debug_assert_eq!(shifted, total_growth);
        Ok(shifted)
    }

    /// Read-only bottom-up preflight for any wide chunk ancestors that would demote on a shrink.
    /// Guarantees zero writes on error even if an earlier inner end or outer suffix is corrupt.
    #[cold]
    #[inline(never)]
    fn preflight_demote_chunks_for_shrink(&self, delta: i64, lim: u32) -> Result<()> {
        if delta >= 0 {
            return Ok(());
        }
        let shrink_delta =
            u32::try_from(delta.unsigned_abs()).map_err(|_| err(K::ArithmeticOverflow))?;
        let VarPath::Nested { depth, .. } = self.path else {
            return Ok(());
        };
        let d = depth as usize;
        let fb = self.fixed_base;
        let vu = self.var_used();
        let mut running_shrink = shrink_delta as u64;
        for k in (0..d).rev() {
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let info = read_chunk_anc_info(
                self.var, vu, list_start, list_tail, chunk_idx, local_idx, true,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            if info.wide
                && (info.payload_len as u64).saturating_sub(running_shrink)
                    <= NARROW_PAYLOAD_LIMIT as u64
            {
                let sh = chunked_list::preflight_narrow_chunk(
                    &self.var[info.list_start as usize..info.list_end as usize],
                    info.list_end - info.list_start,
                    DEFAULT_CHUNK_SIZE,
                    chunk_idx,
                )
                .map_err(|e| e.rebase(fb + info.list_start))?;
                if sh > 0 {
                    running_shrink += sh as u64;
                    let mut runs_buf = [EMPTY_DR; MAX_RUNS];
                    let slots = self
                        .ancestors
                        .as_deref()
                        .and_then(|o| o.as_ref())
                        .ok_or_else(|| err(K::InvalidSchema))?;
                    let rn = collect_runs_prefix(
                        self.var,
                        vu,
                        &slots[..k],
                        self.chunk_ops,
                        true,
                        None,
                        None,
                        &mut runs_buf,
                    )
                    .map_err(|e| rebase_var_err(e, fb))?;
                    let neg = i64::try_from(running_shrink)
                        .ok()
                        .and_then(i64::checked_neg)
                        .ok_or_else(|| err(K::ArithmeticOverflow))?;
                    preflight_dir_runs(self.var, &runs_buf[..rn], neg, lim, None)
                        .map_err(|e| rebase_var_err(e, fb))?;
                }
            }
        }
        Ok(())
    }

    /// Cold path: demotes wide chunk ancestors that dropped to `<= 32_767 B` after a shrinking splice.
    /// Uses Verus-verified `chunked_list::narrow_chunk_in_place` (zero silent truncation, zero writes on error).
    #[cold]
    #[inline(never)]
    fn post_demote_chunks_after_shrink(&mut self) -> Result<u32> {
        let VarPath::Nested { depth, .. } = self.path else {
            return Ok(0);
        };
        let d = depth as usize;
        let fb = self.fixed_base;
        let mut total_shrunk = 0u32;

        // Bottom-up: shrinking an inner chunk further shrinks outer chunks!
        for k in (0..d).rev() {
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let cur_vu = self.var_used();
            let info = read_chunk_anc_info(
                self.var, cur_vu, list_start, list_tail, chunk_idx, local_idx, false,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            if !info.wide || info.payload_len > NARROW_PAYLOAD_LIMIT {
                continue;
            }
            let shrink = ((info.n_items - 1) as u32) * 2;
            let mut runs_buf = [EMPTY_DR; MAX_RUNS];
            let rn = if shrink > 0 {
                let slots = self
                    .ancestors
                    .as_deref()
                    .and_then(|o| o.as_ref())
                    .ok_or_else(|| err(K::InvalidSchema))?;
                let rn = collect_runs_prefix(
                    self.var,
                    cur_vu,
                    &slots[..k],
                    self.chunk_ops,
                    false,
                    None,
                    None,
                    &mut runs_buf,
                )
                .map_err(|e| rebase_var_err(e, fb))?;
                preflight_dir_runs(
                    self.var,
                    &runs_buf[..rn],
                    -(shrink as i64),
                    info.list_end - shrink,
                    None,
                )
                .map_err(|e| rebase_var_err(e, fb))?;
                rn
            } else {
                0
            };

            let old_list_len = info.list_end - info.list_start;
            let (_, actual_shrink) = chunked_list::narrow_chunk_in_place(
                &mut self.var[info.list_start as usize..info.list_end as usize],
                old_list_len,
                DEFAULT_CHUNK_SIZE,
                chunk_idx,
            )
            .map_err(|e| e.rebase(fb + info.list_start))?;
            debug_assert_eq!(actual_shrink, shrink);

            if actual_shrink > 0 {
                splice_reserve(
                    self.used_len,
                    fb,
                    self.var,
                    sp(info.list_end - actual_shrink, info.list_end),
                    0,
                    None,
                    &runs_buf[..rn],
                )
                .map_err(|e| rebase_var_err(e, fb))?;

                total_shrunk += actual_shrink;
                if let Some(Some(slots)) = self.ancestors.as_deref_mut() {
                    slots[k].add_dir_shift(-(actual_shrink as i32));
                    for slot in &mut slots[k + 1..d] {
                        slot.shift_offset(-(actual_shrink as i64));
                    }
                }
            }
        }
        Ok(total_shrunk)
    }

    #[cold]
    #[inline(never)]
    fn splice_reserve_chunked(
        &mut self,
        mut t: Span,
        rl: u32,
        mut cp: Option<CountPatch>,
        mut ex: Option<DirRun>,
    ) -> Result<Span> {
        let old_len = t.end.saturating_sub(t.start);
        let widened = if rl > old_len {
            let shift = self.pre_widen_chunks_for_growth(rl - old_len, t, cp, ex)?;
            if shift > 0 {
                t = sp(t.start + shift, t.end + shift);
                if let Some(c) = &mut cp {
                    c.offset += shift;
                }
                if let Some(r) = &mut ex {
                    r.offset += shift;
                }
            }
            true
        } else {
            if rl < old_len {
                self.preflight_demote_chunks_for_shrink(-((old_len - rl) as i64), t.start)?;
            }
            false
        };
        let mut slot = self.with_runs(!widened, ex, |v, u, fb, r| {
            splice_reserve(u, fb, v, t, rl, cp, r)
        })?;
        if rl < old_len {
            let shrunk = self.post_demote_chunks_after_shrink()?;
            slot = sp(slot.start - shrunk, slot.end - shrunk);
        }
        Ok(slot)
    }

    #[inline(never)]
    fn splice_reserve_runs_cold(
        &mut self,
        t: Span,
        rl: u32,
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<Span> {
        if let Some(ops) = self.chunk_ops {
            return (ops.splice_reserve)(self, t, rl, cp, ex);
        }
        self.with_runs(true, ex, |v, u, fb, r| {
            splice_reserve(u, fb, v, t, rl, cp, r)
        })
    }

    #[inline(never)]
    fn splice_subspan_runs_cold(
        &mut self,
        t: Span,
        rep: &[u8],
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<()> {
        if let Some(ops) = self.chunk_ops {
            let slot = (ops.splice_reserve)(self, t, checked_u32(rep.len())?, cp, ex)?;
            self.var[slot.start as usize..slot.end as usize].copy_from_slice(rep);
            return Ok(());
        }
        self.with_runs(true, ex, |v, u, fb, r| {
            splice_region(u, fb, v, t, rep, cp, r)
        })?;
        Ok(())
    }

    #[inline(always)]
    pub(super) fn splice_subspan(
        &mut self,
        t: Span,
        rep: &[u8],
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<()> {
        let rl = checked_u32(rep.len())?;
        if self.has_no_runs(ex) {
            let slot = self.try_zero_run_reserve(t, rl, cp)?;
            self.var[slot.start as usize..slot.end as usize].copy_from_slice(rep);
            return Ok(());
        }
        self.splice_subspan_runs_cold(t, rep, cp, ex)
    }

    #[inline(always)]
    pub(crate) fn splice_reserve_subspan(
        &mut self,
        t: Span,
        rl: u32,
        cp: Option<CountPatch>,
        ex: Option<DirRun>,
    ) -> Result<Span> {
        if self.has_no_runs(ex) {
            return self.try_zero_run_reserve(t, rl, cp);
        }
        self.splice_reserve_runs_cold(t, rl, cp, ex)
    }

    #[inline(always)]
    pub(crate) fn preflight_ancestors(
        &self,
        delta: i64,
        lim: u32,
        cp: Option<CountPatch>,
    ) -> Result<()> {
        if self.has_no_runs(None) {
            let len = self.var.len();
            if len <= u32::MAX as usize
                && (lim as usize) <= len
                && cp.is_none_or(|c| (c.offset as u64).wrapping_add(4) <= (lim as u64))
            {
                return Ok(());
            }
        }
        self.preflight_ancestors_slow(delta, lim, cp)
    }

    #[inline(never)]
    fn preflight_ancestors_slow(&self, delta: i64, lim: u32, cp: Option<CountPatch>) -> Result<()> {
        let fb = self.fixed_base;
        let vu = self.var_used();
        let res = match self.path {
            VarPath::Root { ord, count } => {
                if count == 0 || ord >= count {
                    return Err(err(K::InvalidSchema));
                }
                if ord + 1 >= count {
                    preflight_dir_runs(self.var, &[], delta, lim, cp)
                } else {
                    let db = ((count - 1) as u32) * 4;
                    let plen = vu.checked_sub(db).ok_or_else(|| err_at(K::Truncated, vu))?;
                    let r =
                        DirRun::new_u32((ord as u32) * 4, (count - 1 - ord) as u32, 4, plen, true);
                    preflight_dir_runs(self.var, &[r], delta, lim, cp)
                }
            }
            VarPath::Span { .. } => preflight_dir_runs(self.var, &[], delta, lim, cp),
            VarPath::Nested { depth, .. } => {
                if let Some(ops) = self.chunk_ops {
                    if delta < 0 {
                        (ops.preflight_demote)(self, delta, lim)?;
                    }
                }
                dispatch_nested_ref(
                    self.var,
                    vu,
                    depth,
                    self.ancestors.as_deref(),
                    self.chunk_ops,
                    None,
                    None,
                    |r| preflight_dir_runs(self.var, r, delta, lim, cp),
                )
            }
        };
        res.map_err(|e| rebase_var_err(e, fb))
    }

    /// Replaces this entire region with `repl` (equal-length direct overwrite fast path).
    #[inline(always)]
    pub fn splice_replace(&mut self, repl: &[u8]) -> Result<()> {
        let s = self.span()?;
        if (s.end.wrapping_sub(s.start)) as usize == repl.len() {
            self.var[s.start as usize..s.end as usize].copy_from_slice(repl);
            return Ok(());
        }
        self.splice_subspan(s, repl, None, None)
    }
    pub(super) fn splice_reserve_and_write(
        &mut self,
        nlen: u32,
        w: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let s = self.span()?;
        let slot = if s.end - s.start == nlen {
            s
        } else {
            self.splice_reserve_subspan(s, nlen, None, None)?
        };
        w(&mut self.var[slot.start as usize..slot.end as usize])
    }
    /// Measures and encodes `init` for schema `T` over this region (validate-before-write).
    pub fn splice_encode<T: Schema>(&mut self, init: &T::Init<'_>) -> Result<()> {
        self.splice_reserve_and_write(T::measure(init)?, |dst| T::encode(init, dst))
    }
    fn adjust_tail(&mut self, tail: u32, old: u32, new: u32) -> Result<()> {
        if new > old {
            self.splice_reserve_subspan(sp(tail, tail), new - old, None, None)?;
        } else if new < old {
            self.splice_reserve_subspan(sp(tail - (old - new), tail), 0, None, None)?;
        }
        Ok(())
    }

    /// Computes exact headroom to withhold from a nested growable `op` so chunk widening never fails `Capacity`.
    fn growable_op_spare_limit(&self, spare: u32) -> Result<u32> {
        let VarPath::Nested { depth, .. } = self.path else {
            return Ok(spare);
        };
        let d = depth as usize;
        let vu = self.var_used();
        let fb = self.fixed_base;
        let mut max_widen = 0u32;
        let mut min_headroom = u32::MAX;
        for k in 0..d {
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let info = read_chunk_anc_info(
                self.var, vu, list_start, list_tail, chunk_idx, local_idx, true,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            if !info.wide {
                let room = NARROW_PAYLOAD_LIMIT.saturating_sub(info.payload_len);
                min_headroom = min_headroom.min(room);
                max_widen = max_widen.saturating_add(((info.n_items - 1) as u32) * 2);
            }
        }
        if max_widen == 0 || spare <= min_headroom {
            return Ok(spare);
        }
        if spare <= min_headroom.saturating_add(max_widen) {
            return Ok(min_headroom);
        }
        Ok(spare - max_widen)
    }

    /// Cold path: commits a nested growable `op` that grew inside narrow chunk ancestors needing promotion.
    #[cold]
    #[inline(never)]
    fn commit_growable_with_chunk_widen(
        &mut self,
        mut s_start: u32,
        old: u32,
        new: u32,
        suffix: u32,
        parked: u32,
        cap: u32,
    ) -> Result<()> {
        let VarPath::Nested { depth, .. } = self.path else {
            return Err(err(K::InvalidSchema));
        };
        let d = depth as usize;
        let fb = self.fixed_base;
        let vu = self.var_used();
        let delta = new - old;

        // Bottom-up: decide which chunk ancestors need widening.
        let mut need = [false; MAX_DEPTH];
        let mut running_delta = delta as u64;
        for k in (0..d).rev() {
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let info = read_chunk_anc_info(
                self.var, vu, list_start, list_tail, chunk_idx, local_idx, true,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            if !info.wide && (info.payload_len as u64) + running_delta > NARROW_PAYLOAD_LIMIT as u64
            {
                need[k] = true;
                running_delta += (((info.n_items - 1) as u32) * 2) as u64;
            }
        }

        // Top-down: widen each chunk by shifting `[chunk_start + old_dir .. s_start + new]` right by `+dg`.
        for k in 0..d {
            if !need[k] {
                continue;
            }
            let Some((list_start, list_tail, chunk_idx, local_idx)) =
                chunk_slot(self.ancestors.as_deref(), k)?
            else {
                continue;
            };
            let cur_vu = self.var_used();
            let info = read_chunk_anc_info(
                self.var, cur_vu, list_start, list_tail, chunk_idx, local_idx, true,
            )
            .map_err(|e| rebase_var_err(e, fb))?;
            let n = info.n_items;
            let cs = info.abs_chunk_start;
            let old_dir = info.dir_bytes;
            let new_dir = 2 + ((n - 1) as u32) * 4;
            let dg = new_dir - old_dir;

            if dg > 0 {
                let mut runs_buf = [EMPTY_DR; MAX_RUNS];
                let rn = {
                    let slots = self
                        .ancestors
                        .as_deref()
                        .and_then(|o| o.as_ref())
                        .ok_or_else(|| err(K::InvalidSchema))?;
                    collect_runs_prefix(
                        self.var,
                        cur_vu,
                        &slots[..k],
                        self.chunk_ops,
                        false,
                        None,
                        info.outer_run,
                        &mut runs_buf,
                    )
                    .map_err(|e| rebase_var_err(e, fb))?
                };
                let next_used = check_add_u32(*self.used_len, dg)?;
                preflight_dir_runs(self.var, &runs_buf[..rn], dg as i64, cs + old_dir, None)
                    .map_err(|e| rebase_var_err(e, fb))?;
                // Shift `[cs + old_dir .. s_start + new]` right by `+dg` (disjoint from `[parked .. cap]`).
                move_bytes(self.var, sp(cs + old_dir, s_start + new), cs + new_dir)
                    .map_err(|e| rebase_var_err(e, fb))?;
                // Rewrite (n - 1) inner ends backwards from u16 -> u32.
                for i in (0..(n - 1) as usize).rev() {
                    let e = u16le(self.var, cs as usize + 2 + i * 2) as u32;
                    self.var[cs as usize + 2 + i * 4..cs as usize + 6 + i * 4]
                        .copy_from_slice(&e.to_le_bytes());
                }
                patch_dir_runs(self.var, &runs_buf[..rn], dg as i64, cs + old_dir)
                    .map_err(|e| rebase_var_err(e, fb))?;
                *self.used_len = next_used;
                s_start += dg;
                if let Some(Some(slots)) = self.ancestors.as_deref_mut() {
                    slots[k].add_dir_shift(dg as i32);
                    for slot in &mut slots[k + 1..d] {
                        slot.shift_offset(dg as i64);
                    }
                }
            }
            let wide_hdr = n | WIDE_CHUNK_FLAG;
            self.var[cs as usize..cs as usize + 2].copy_from_slice(&wide_hdr.to_le_bytes());
        }

        // Restore suffix (if any) directly after `s_start + new`.
        if suffix > 0 {
            move_bytes(self.var, sp(parked, cap), s_start + new)
                .map_err(|e| rebase_var_err(e, fb))?;
        }

        // Finally patch all (now wide!) ancestor runs by `+delta` via Verus-verified `patch_dir_runs`.
        let cur_vu = self.var_used();
        let mut runs_buf = [EMPTY_DR; MAX_RUNS];
        let rn = {
            let slots = self
                .ancestors
                .as_deref()
                .and_then(|o| o.as_ref())
                .ok_or_else(|| err(K::InvalidSchema))?;
            collect_runs_prefix(
                self.var,
                cur_vu,
                &slots[..d],
                self.chunk_ops,
                false,
                None,
                None,
                &mut runs_buf,
            )
            .map_err(|e| rebase_var_err(e, fb))?
        };
        let next_used = check_add_u32(*self.used_len, delta)?;
        patch_dir_runs(self.var, &runs_buf[..rn], delta as i64, s_start)
            .map_err(|e| rebase_var_err(e, fb))?;
        *self.used_len = next_used;
        Ok(())
    }

    /// Runs an in-place growable/shrinkable primitive (`chunked_list`) over
    /// this region, preserving ancestor `DirRun`s, chunk narrow<->wide invariants,
    /// error rebasing, and zero-writes-on-error.
    #[inline]
    pub(crate) fn edit_growable_in_place<R>(
        &mut self,
        try_first: bool,
        mut op: impl FnMut(&mut [u8], u32) -> Result<(u32, R)>,
    ) -> Result<R> {
        let mut out: Option<R> = None;
        self.edit_growable_dyn(try_first, &mut |buf, old| {
            let (new, val) = op(buf, old)?;
            out = Some(val);
            Ok(new)
        })?;
        out.ok_or_else(|| err(K::InvalidSchema))
    }

    #[inline(never)]
    fn edit_growable_dyn(
        &mut self,
        try_first: bool,
        op: &mut dyn FnMut(&mut [u8], u32) -> Result<u32>,
    ) -> Result<()> {
        let s = self.span()?;
        let (fb, old, vu, cap) = (
            self.fixed_base,
            s.end - s.start,
            self.var_used(),
            checked_u32(self.var.len())?,
        );
        let _ = check_add_u32(fb, cap)?;
        let (base, suffix, spare) = (check_add_u32(fb, s.start)?, vu - s.end, cap - vu);
        let chunk_ops = self.chunk_ops;
        if old > 0 {
            self.preflight_ancestors(-(old as i64), s.start, None)?;
        }
        if spare > 0 {
            if let Some(ops) = chunk_ops {
                if let VarPath::Nested { depth, .. } = self.path {
                    let all_skip = [true; MAX_DEPTH];
                    dispatch_nested_ref(
                        self.var,
                        vu,
                        depth,
                        self.ancestors.as_deref(),
                        Some(ops),
                        Some(&all_skip),
                        None,
                        |r| preflight_dir_runs(self.var, r, spare as i64, s.start, None),
                    )
                    .map_err(|e| rebase_var_err(e, fb))?;
                }
            } else {
                self.preflight_ancestors(spare as i64, s.start, None)?;
            }
        }
        let op_spare = if let Some(ops) = chunk_ops {
            if spare > 0 {
                (ops.growable_spare)(self, spare)?
            } else {
                0
            }
        } else {
            spare
        };

        if suffix == 0 {
            let op_end = (s.end + op_spare) as usize;
            let new =
                op(&mut self.var[s.start as usize..op_end], old).map_err(|e| e.rebase(base))?;
            if let Some(ops) = chunk_ops {
                if new > old {
                    (ops.commit_growable)(self, s.start, old, new, 0, cap, cap)?;
                } else {
                    self.adjust_tail(s.end, old, new)?;
                }
            } else {
                self.adjust_tail(s.end, old, new)?;
            }
            return Ok(());
        }
        if try_first || op_spare == 0 {
            match op(&mut self.var[s.start as usize..s.end as usize], old) {
                Ok(new) => {
                    if new < old {
                        self.splice_reserve_subspan(sp(s.start + new, s.end), 0, None, None)?;
                    }
                    return Ok(());
                }
                Err(Error::Fault {
                    kind: K::Capacity, ..
                }) if op_spare > 0 => {}
                Err(e) => return Err(e.rebase(base)),
            }
        }
        let parked = cap - suffix;
        rotate_suffix(self.var, s.end as usize, vu as usize, parked as usize, true);
        let op_end = (s.end + op_spare) as usize;
        match op(&mut self.var[s.start as usize..op_end], old) {
            Ok(new) => {
                if let Some(ops) = chunk_ops {
                    if new > old {
                        (ops.commit_growable)(self, s.start, old, new, suffix, parked, cap)?;
                    } else {
                        move_bytes(self.var, sp(parked, cap), s.start + new)
                            .map_err(|e| rebase_var_err(e, fb))?;
                        self.adjust_tail(vu, old, new)?;
                    }
                } else {
                    move_bytes(self.var, sp(parked, cap), s.start + new)
                        .map_err(|e| rebase_var_err(e, fb))?;
                    self.adjust_tail(vu, old, new)?;
                }
                Ok(())
            }
            Err(e) => {
                rotate_suffix(
                    self.var,
                    s.end as usize,
                    vu as usize,
                    parked as usize,
                    false,
                );
                Err(e.rebase(base))
            }
        }
    }

    #[inline(always)]
    pub(crate) fn descend_fixed_leaf(self, child: Span) -> VarRegion<'a> {
        let vu = self.var_used();
        VarRegion::mk(
            self.var,
            self.used_len,
            self.fixed_base,
            None,
            VarPath::Span {
                start: child.start,
                tail: vu.wrapping_sub(child.end),
            },
            None,
        )
    }

    fn descend_with_ops(
        mut self,
        child: Span,
        extra: Option<AncestorRun>,
        chunk_ops: Option<&'static ChunkOps>,
    ) -> Result<VarRegion<'a>> {
        let (vu, fb) = (self.var_used(), self.fixed_base);
        if child.start > child.end || child.end > vu {
            return Err(err_at(K::InvalidBoundary, check_add_u32(fb, child.start)?));
        }
        let mut depth = match self.path {
            VarPath::Root { ord, count } => match struct_anc_run(0, ord, count, vu, vu, fb)? {
                Some(run) => {
                    push_ancestor(&mut self.ancestors, 0, run)?;
                    1
                }
                None => 0,
            },
            VarPath::Span { .. } => 0,
            VarPath::Nested { depth, .. } => depth as usize,
        };
        if let Some(run) = extra {
            push_ancestor(&mut self.ancestors, depth, run)?;
            depth += 1;
        }
        let ops = chunk_ops.or(self.chunk_ops);
        let path = if depth == 0 {
            VarPath::Span {
                start: child.start,
                tail: vu - child.end,
            }
        } else {
            let mut seen_shift = 0i16;
            if ops.is_some() {
                if let Some(slots) = self.ancestors.as_deref().and_then(|o| o.as_ref()) {
                    let mut i = 0usize;
                    while i < depth {
                        if let AncestorRun::Chunk { dir_shift, .. } = slots[i] {
                            seen_shift += dir_shift as i16;
                        }
                        i += 1;
                    }
                }
            }
            VarPath::Nested {
                start: child.start,
                tail: vu - child.end,
                seen_shift,
                depth: depth as u8,
            }
        };
        Ok(VarRegion::mk(
            self.var,
            self.used_len,
            fb,
            self.ancestors,
            path,
            ops,
        ))
    }

    pub(super) fn descend_to(
        self,
        child: Span,
        extra: Option<AncestorRun>,
    ) -> Result<VarRegion<'a>> {
        self.descend_with_ops(child, extra, None)
    }

    pub(crate) fn descend_chunk(self, child: Span, anc: AncestorRun) -> Result<VarRegion<'a>> {
        self.descend_with_ops(child, Some(anc), Some(&CHUNK_OPS))
    }

    /// Consumes `self` and descends into variable field `ord` of a nested Blubber struct.
    pub fn descend_struct_field(self, fl: u32, ord: u16, vc: u16) -> Result<VarRegion<'a>> {
        let (p, fb) = (self.span()?, self.fixed_base);
        if p.end - p.start < fl {
            return Err(err_at(K::Truncated, check_add_u32(fb, p.start)?));
        }
        let vs = p.start + fl;
        let rel = struct_var_span(&self.active_var()[vs as usize..p.end as usize], ord, vc)
            .map_err(|e| rebase_var_err(e, fb + vs))?;
        let ex = struct_anc_run(vs, ord, vc, p.end, self.var_used(), fb)?;
        self.descend_to(sp(vs + rel.start, vs + rel.end), ex)
    }

    pub(super) fn descend_tag(self, expected: u8) -> Result<Option<VarRegion<'a>>> {
        let s = self.span()?;
        if s.start == s.end {
            return Err(err_at(
                K::Truncated,
                check_add_u32(self.fixed_base, s.start)?,
            ));
        }
        if self.active_var()[s.start as usize] != expected {
            return Ok(None);
        }
        Ok(Some(self.descend_to(sp(s.start + 1, s.end), None)?))
    }

    /// Consumes `self` and, if byte 0 equals `expected_tag`, descends into the variant's struct payload.
    pub fn descend_enum_variant(
        self,
        tag: u8,
        fl: u32,
        vc: u16,
    ) -> Result<Option<RecordRegion<'a>>> {
        match self.descend_tag(tag)? {
            Some(c) => Ok(Some(RecordRegion::new(c, fl, vc)?)),
            None => Ok(None),
        }
    }
}
