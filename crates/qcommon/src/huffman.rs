//! Port of `code/qcommon/huffman.c` (adaptive Huffman for Q3 messages).

use std::sync::OnceLock;

use crate::msg_hdata::MSG_HDATA;

pub(crate) const HMAX: i32 = 256;
pub(crate) const NYT: i32 = HMAX;
pub(crate) const INTERNAL_NODE: i32 = HMAX + 1;

const NODE_CAP: usize = 768;
const PTR_CAP: usize = 768;
const LOC_CAP: usize = 257;

type NodeId = usize;
type SlotId = usize;

#[derive(Clone, Copy, Debug, Default)]
struct Node {
    left: Option<NodeId>,
    right: Option<NodeId>,
    parent: Option<NodeId>,
    next: Option<NodeId>,
    prev: Option<NodeId>,
    head: Option<SlotId>,
    weight: i32,
    symbol: i32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    value: Option<NodeId>,
    free_next: Option<SlotId>,
}

/// Adaptive Huffman tree state (replaces `huff_t` and its node pointer pools).
#[derive(Clone, Debug)]
pub struct Huffman {
    bloc_node: usize,
    bloc_ptrs: usize,
    tree: Option<NodeId>,
    lhead: Option<NodeId>,
    ltail: Option<NodeId>,
    loc: [Option<NodeId>; LOC_CAP],
    freelist: Option<SlotId>,
    nodes: Vec<Node>,
    slots: Vec<Slot>,
}

impl Huffman {
    /// Initialize a tree containing only the NYT node, as `Huff_Init` does.
    #[must_use]
    pub fn new() -> Self {
        let mut huff = Self {
            bloc_node: 0,
            bloc_ptrs: 0,
            tree: None,
            lhead: None,
            ltail: None,
            loc: [None; LOC_CAP],
            freelist: None,
            nodes: vec![Node::default(); NODE_CAP],
            slots: vec![Slot::default(); PTR_CAP],
        };
        let id = huff.alloc_node();
        huff.tree = Some(id);
        huff.lhead = Some(id);
        huff.ltail = Some(id);
        huff.loc[usize::try_from(NYT).unwrap_or(0)] = Some(id);
        huff.nodes[id].symbol = NYT;
        huff.nodes[id].weight = 0;
        huff
    }

    fn alloc_node(&mut self) -> NodeId {
        let id = self.bloc_node;
        self.bloc_node += 1;
        if id >= self.nodes.len() {
            self.nodes.resize(id + 1, Node::default());
        }
        id
    }

    fn get_ppnode(&mut self) -> SlotId {
        if let Some(slot) = self.freelist {
            self.freelist = self.slots[slot].free_next;
            slot
        } else {
            let id = self.bloc_ptrs;
            self.bloc_ptrs += 1;
            if id >= self.slots.len() {
                self.slots.resize(id + 1, Slot::default());
            }
            id
        }
    }

    fn free_ppnode(&mut self, slot: SlotId) {
        self.slots[slot].value = None;
        self.slots[slot].free_next = self.freelist;
        self.freelist = Some(slot);
    }

    fn swap(&mut self, node1: NodeId, node2: NodeId) {
        let par1 = self.nodes[node1].parent;
        let par2 = self.nodes[node2].parent;

        if let Some(par) = par1 {
            if self.nodes[par].left == Some(node1) {
                self.nodes[par].left = Some(node2);
            } else {
                self.nodes[par].right = Some(node2);
            }
        } else {
            self.tree = Some(node2);
        }

        if let Some(par) = par2 {
            if self.nodes[par].left == Some(node2) {
                self.nodes[par].left = Some(node1);
            } else {
                self.nodes[par].right = Some(node1);
            }
        } else {
            self.tree = Some(node1);
        }

        self.nodes[node1].parent = par2;
        self.nodes[node2].parent = par1;
    }

    fn swap_list(&mut self, node1: NodeId, node2: NodeId) {
        let next1 = self.nodes[node1].next;
        self.nodes[node1].next = self.nodes[node2].next;
        self.nodes[node2].next = next1;

        let prev1 = self.nodes[node1].prev;
        self.nodes[node1].prev = self.nodes[node2].prev;
        self.nodes[node2].prev = prev1;

        if self.nodes[node1].next == Some(node1) {
            self.nodes[node1].next = Some(node2);
        }
        if self.nodes[node2].next == Some(node2) {
            self.nodes[node2].next = Some(node1);
        }
        if let Some(next) = self.nodes[node1].next {
            self.nodes[next].prev = Some(node1);
        }
        if let Some(next) = self.nodes[node2].next {
            self.nodes[next].prev = Some(node2);
        }
        if let Some(prev) = self.nodes[node1].prev {
            self.nodes[prev].next = Some(node1);
        }
        if let Some(prev) = self.nodes[node2].prev {
            self.nodes[prev].next = Some(node2);
        }
    }

    fn increment(&mut self, node: Option<NodeId>) {
        let Some(node) = node else {
            return;
        };

        if let Some(next) = self.nodes[node].next
            && self.nodes[next].weight == self.nodes[node].weight
        {
            let lnode = self.nodes[node]
                .head
                .and_then(|slot| self.slots.get(slot))
                .and_then(|slot| slot.value);
            if let Some(lnode) = lnode {
                if Some(lnode) != self.nodes[node].parent {
                    self.swap(lnode, node);
                }
                self.swap_list(lnode, node);
            }
        }

        if let Some(prev) = self.nodes[node].prev {
            if self.nodes[prev].weight == self.nodes[node].weight {
                if let Some(slot) = self.nodes[node].head
                    && let Some(entry) = self.slots.get_mut(slot)
                {
                    entry.value = Some(prev);
                }
            } else if let Some(slot) = self.nodes[node].head {
                if let Some(entry) = self.slots.get_mut(slot) {
                    entry.value = None;
                }
                self.free_ppnode(slot);
            }
        } else if let Some(slot) = self.nodes[node].head {
            if let Some(entry) = self.slots.get_mut(slot) {
                entry.value = None;
            }
            self.free_ppnode(slot);
        }

        self.nodes[node].weight = self.nodes[node].weight.wrapping_add(1);

        if let Some(next) = self.nodes[node].next {
            if self.nodes[next].weight == self.nodes[node].weight {
                self.nodes[node].head = self.nodes[next].head;
            } else {
                let slot = self.get_ppnode();
                self.nodes[node].head = Some(slot);
                if let Some(entry) = self.slots.get_mut(slot) {
                    entry.value = Some(node);
                }
            }
        } else {
            let slot = self.get_ppnode();
            self.nodes[node].head = Some(slot);
            if let Some(entry) = self.slots.get_mut(slot) {
                entry.value = Some(node);
            }
        }

        if let Some(parent) = self.nodes[node].parent {
            self.increment(Some(parent));
            if self.nodes[node].prev == Some(parent) {
                self.swap_list(node, parent);
                if let Some(slot) = self.nodes[node].head
                    && self.slots[slot].value == Some(node)
                {
                    self.slots[slot].value = Some(parent);
                }
            }
        }
    }

    /// Port of `Huff_addRef`.
    pub fn add_ref(&mut self, ch: u8) {
        let ch_idx = usize::from(ch);
        let loc = self.loc.get(ch_idx).copied().flatten();
        if loc.is_none() {
            let Some(lhead) = self.lhead else {
                return;
            };
            let tnode = self.alloc_node();
            let tnode2 = self.alloc_node();

            self.nodes[tnode2].symbol = INTERNAL_NODE;
            self.nodes[tnode2].weight = 1;
            let lhead_next = self.nodes[lhead].next;
            self.nodes[tnode2].next = lhead_next;
            if let Some(next) = lhead_next {
                self.nodes[next].prev = Some(tnode2);
                if self.nodes[next].weight == 1 {
                    self.nodes[tnode2].head = self.nodes[next].head;
                } else {
                    let slot = self.get_ppnode();
                    self.nodes[tnode2].head = Some(slot);
                    if let Some(entry) = self.slots.get_mut(slot) {
                        entry.value = Some(tnode2);
                    }
                }
            } else {
                let slot = self.get_ppnode();
                self.nodes[tnode2].head = Some(slot);
                if let Some(entry) = self.slots.get_mut(slot) {
                    entry.value = Some(tnode2);
                }
            }
            self.nodes[lhead].next = Some(tnode2);
            self.nodes[tnode2].prev = Some(lhead);

            self.nodes[tnode].symbol = i32::from(ch);
            self.nodes[tnode].weight = 1;
            let lhead_next = self.nodes[lhead].next;
            self.nodes[tnode].next = lhead_next;
            if let Some(next) = lhead_next {
                self.nodes[next].prev = Some(tnode);
                if self.nodes[next].weight == 1 {
                    self.nodes[tnode].head = self.nodes[next].head;
                } else {
                    let slot = self.get_ppnode();
                    self.nodes[tnode].head = Some(slot);
                    if let Some(entry) = self.slots.get_mut(slot) {
                        entry.value = Some(tnode2);
                    }
                }
            } else {
                let slot = self.get_ppnode();
                self.nodes[tnode].head = Some(slot);
                if let Some(entry) = self.slots.get_mut(slot) {
                    entry.value = Some(tnode);
                }
            }
            self.nodes[lhead].next = Some(tnode);
            self.nodes[tnode].prev = Some(lhead);
            self.nodes[tnode].left = None;
            self.nodes[tnode].right = None;

            let lhead_parent = self.nodes[lhead].parent;
            if let Some(parent) = lhead_parent {
                if self.nodes[parent].left == Some(lhead) {
                    self.nodes[parent].left = Some(tnode2);
                } else {
                    self.nodes[parent].right = Some(tnode2);
                }
            } else {
                self.tree = Some(tnode2);
            }

            self.nodes[tnode2].right = Some(tnode);
            self.nodes[tnode2].left = Some(lhead);

            self.nodes[tnode2].parent = lhead_parent;
            self.nodes[lhead].parent = Some(tnode2);
            self.nodes[tnode].parent = Some(tnode2);

            self.loc[ch_idx] = Some(tnode);

            let parent = self.nodes[tnode2].parent;
            self.increment(parent);
        } else {
            self.increment(loc);
        }
    }

    fn add_bit_static(bit: i32, fout: &mut [u8], bloc: &mut i32) {
        if *bloc % 8 == 0 {
            let idx = usize::try_from(*bloc >> 3).unwrap_or(usize::MAX);
            if let Some(byte) = fout.get_mut(idx) {
                *byte = 0;
            }
        }
        let idx = usize::try_from(*bloc >> 3).unwrap_or(usize::MAX);
        if let Some(byte) = fout.get_mut(idx) {
            *byte |= u8::from(bit != 0) << (*bloc & 7);
        }
        *bloc += 1;
    }

    pub(crate) fn get_bit_static(fin: &[u8], bloc: &mut i32) -> i32 {
        let idx = usize::try_from(*bloc >> 3).unwrap_or(usize::MAX);
        let shift = *bloc & 7;
        let byte = fin.get(idx).copied().unwrap_or(0);
        *bloc += 1;
        i32::from((byte >> shift) & 1)
    }

    fn send(
        &self,
        node: NodeId,
        child: Option<NodeId>,
        fout: &mut [u8],
        maxoffset: i32,
        bloc: &mut i32,
    ) {
        if let Some(parent) = self.nodes[node].parent {
            self.send(parent, Some(node), fout, maxoffset, bloc);
        }
        if let Some(child) = child {
            if *bloc >= maxoffset {
                *bloc = maxoffset + 1;
                return;
            }
            if self.nodes[node].right == Some(child) {
                Self::add_bit_static(1, fout, bloc);
            } else {
                Self::add_bit_static(0, fout, bloc);
            }
        }
    }

    /// Port of `Huff_transmit` using the given bit offset.
    pub(crate) fn transmit_with_bloc(
        &self,
        ch: i32,
        fout: &mut [u8],
        maxoffset: i32,
        bloc: &mut i32,
    ) {
        let ch_idx = usize::try_from(ch).unwrap_or(usize::MAX);
        let loc = self.loc.get(ch_idx).copied().flatten();
        if loc.is_none() {
            self.transmit_with_bloc(NYT, fout, maxoffset, bloc);
            for i in (0..8).rev() {
                let bit = (ch >> i) & 1;
                Self::add_bit_static(bit, fout, bloc);
            }
        } else if let Some(node) = loc {
            self.send(node, None, fout, maxoffset, bloc);
        }
    }

    /// Port of `Huff_transmit` with a fresh bit offset.
    pub fn transmit(&self, ch: i32, fout: &mut [u8], maxoffset: i32, bloc: &mut i32) {
        self.transmit_with_bloc(ch, fout, maxoffset, bloc);
    }

    /// Port of `Huff_offsetTransmit`.
    pub(crate) fn offset_transmit(
        &self,
        ch: i32,
        fout: &mut [u8],
        offset: &mut i32,
        maxoffset: i32,
    ) {
        let mut bloc = *offset;
        let ch_idx = usize::try_from(ch).unwrap_or(usize::MAX);
        if let Some(node) = self.loc.get(ch_idx).copied().flatten() {
            self.send(node, None, fout, maxoffset, &mut bloc);
        }
        *offset = bloc;
    }

    /// Port of `Huff_offsetReceive` starting from the tree root.
    pub(crate) fn offset_receive_root(
        &self,
        ch: &mut i32,
        fin: &[u8],
        offset: &mut i32,
        maxoffset: i32,
    ) {
        let mut bloc = *offset;
        let mut current = self.tree;
        while let Some(id) = current {
            if self.nodes[id].symbol != INTERNAL_NODE {
                break;
            }
            if bloc >= maxoffset {
                *ch = 0;
                *offset = maxoffset + 1;
                return;
            }
            let bit = Self::get_bit_static(fin, &mut bloc);
            current = if bit != 0 {
                self.nodes[id].right
            } else {
                self.nodes[id].left
            };
        }
        match current {
            Some(id) => {
                *ch = self.nodes[id].symbol;
                *offset = bloc;
            }
            None => {
                *ch = 0;
                // C returns without assigning *offset here.
            }
        }
    }

    /// Port of `Huff_Compress` on `buf[..cursize]` at `offset`; returns the
    /// new `cursize`.
    #[must_use]
    pub fn compress(&mut self, buf: &mut [u8], offset: usize, cursize: usize) -> usize {
        if cursize <= offset {
            return cursize;
        }
        let size = cursize - offset;
        let mut seq = vec![0_u8; 65536];
        seq[0] = u8::try_from((size >> 8) & 0xff).unwrap_or(0);
        seq[1] = u8::try_from(size & 0xff).unwrap_or(0);
        let mut bloc = 16_i32;
        let maxoffset = i32::try_from(size << 3).unwrap_or(i32::MAX);

        for i in 0..size {
            let ch = i32::from(buf[offset + i]);
            self.transmit_with_bloc(ch, &mut seq, maxoffset, &mut bloc);
            self.add_ref(buf[offset + i]);
        }

        bloc += 8;
        let bytes = usize::try_from(bloc >> 3).unwrap_or(0);
        let copy_len = bytes.min(buf.len().saturating_sub(offset)).min(seq.len());
        if copy_len > 0 {
            buf[offset..offset + copy_len].copy_from_slice(&seq[..copy_len]);
        }
        offset.saturating_add(bytes)
    }

    /// Port of `Huff_Decompress` on `buf[..cursize]` at `offset`; returns the
    /// new `cursize`.
    #[must_use]
    pub fn decompress(
        &mut self,
        buf: &mut [u8],
        maxsize: usize,
        offset: usize,
        cursize: usize,
    ) -> usize {
        if cursize <= offset {
            return cursize;
        }
        let size = cursize - offset;
        if size == 1 {
            return offset;
        }
        let buffer = &buf[offset..];
        if buffer.len() < 2 {
            return cursize;
        }
        let mut cch = i32::from(buffer[0]) * 256 + i32::from(buffer[1]);
        let max_output = maxsize.saturating_sub(offset);
        let max_output_i32 = i32::try_from(max_output).unwrap_or(i32::MAX);
        if cch > max_output_i32 {
            cch = max_output_i32;
        }
        let mut bit_offset = 16_i32;
        let bit_count = i32::try_from(size << 3).unwrap_or(i32::MAX);
        let mut seq = vec![0_u8; 65536];
        let mut j = 0_usize;

        for _ in 0..cch.max(0) {
            let mut ch = 0_i32;
            let fin = &buf[offset..];
            self.offset_receive_root(&mut ch, fin, &mut bit_offset, bit_count);
            if bit_offset > bit_count {
                break;
            }
            if ch == NYT {
                if bit_offset + 8 > bit_count {
                    break;
                }
                ch = 0;
                for _ in 0..8 {
                    ch = (ch << 1) + Self::get_bit_static(&buf[offset..], &mut bit_offset);
                }
            }
            if j < seq.len() {
                seq[j] = u8::try_from(ch).unwrap_or(0);
            }
            j += 1;
            self.add_ref(u8::try_from(ch).unwrap_or(0));
        }

        let copy_len = j.min(buf.len().saturating_sub(offset)).min(seq.len());
        if copy_len > 0 {
            buf[offset..offset + copy_len].copy_from_slice(&seq[..copy_len]);
        }
        offset.saturating_add(j)
    }
}

impl Default for Huffman {
    fn default() -> Self {
        Self::new()
    }
}

/// Global message Huffman tables built from `msg_hData`, replacing `msgHuff`.
pub(crate) struct MessageHuffman {
    pub(crate) compressor: Huffman,
    pub(crate) decompressor: Huffman,
}

static MESSAGE_HUFFMAN: OnceLock<MessageHuffman> = OnceLock::new();

pub(crate) fn message_huffman() -> &'static MessageHuffman {
    MESSAGE_HUFFMAN.get_or_init(|| {
        let mut compressor = Huffman::new();
        let mut decompressor = Huffman::new();
        for (i, &count) in MSG_HDATA.iter().enumerate() {
            let byte = u8::try_from(i).unwrap_or(0);
            for _ in 0..count {
                compressor.add_ref(byte);
                decompressor.add_ref(byte);
            }
        }
        MessageHuffman {
            compressor,
            decompressor,
        }
    })
}

/// Compress a message buffer using a fresh adaptive tree (`Huff_Compress`).
#[must_use]
pub fn huff_compress(buf: &mut [u8], offset: usize, cursize: usize) -> usize {
    Huffman::new().compress(buf, offset, cursize)
}

/// Decompress a message buffer using a fresh adaptive tree (`Huff_Decompress`).
#[must_use]
pub fn huff_decompress(buf: &mut [u8], maxsize: usize, offset: usize, cursize: usize) -> usize {
    Huffman::new().decompress(buf, maxsize, offset, cursize)
}
