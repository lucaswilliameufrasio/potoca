//! Ordinary tests, not verification: they enumerate every call sequence up to
//! a small length and check the case study's properties after each call.
//! They show the planted defects; they say nothing about longer sequences.

use tickets_rust::{buggy, correct};

type Op = (u8, i64);

fn sequences(len: usize, ops: &[Op]) -> Vec<Vec<Op>> {
    let mut out = vec![vec![]];
    for _ in 0..len {
        out = out
            .into_iter()
            .flat_map(|s| {
                ops.iter().map(move |op| {
                    let mut t = s.clone();
                    t.push(*op);
                    t
                })
            })
            .collect();
    }
    out
}

fn inventory_ops() -> Vec<Op> {
    (0u8..4)
        .flat_map(|k| (0i64..=2).map(move |q| (k, q)))
        .collect()
}

macro_rules! stock_violation {
    ($m:ident, $seqs:expr) => {{
        let mut first = None;
        'outer: for seq in $seqs {
            let inv = $m::inventory::Inventory::new(3);
            for &(k, q) in seq {
                let _ = match k {
                    0 => inv.reserve(q),
                    1 => inv.confirm(q),
                    2 => inv.expire(q),
                    _ => inv.refund(q),
                };
                let s = inv.snapshot();
                let ok = s.sold <= s.capacity
                    && s.available >= 0
                    && s.available + s.reserved + s.sold + s.refunded == s.capacity;
                if !ok {
                    first = Some(seq.clone());
                    break 'outer;
                }
            }
        }
        first
    }};
}

#[test]
fn correct_inventory_keeps_stock_consistent_up_to_four_calls() {
    let seqs = sequences(4, &inventory_ops());
    assert_eq!(stock_violation!(correct, &seqs), None);
}

#[test]
fn buggy_inventory_oversells_or_creates_stock() {
    let seqs = sequences(2, &inventory_ops());
    let cx = stock_violation!(buggy, &seqs).expect("the planted bug should show up");
    assert!(cx.len() <= 2);
}

fn payment_ops() -> Vec<(u32, u8)> {
    (1u32..=3)
        .flat_map(|s| (0u8..3).map(move |e| (s, e)))
        .collect()
}

fn event(e: u8) -> correct::payment::Event {
    match e {
        0 => correct::payment::Event::Authorized,
        1 => correct::payment::Event::Captured,
        _ => correct::payment::Event::Refunded,
    }
}

fn payment_sequences(len: usize) -> Vec<Vec<(u32, u8)>> {
    let ops = payment_ops();
    let mut out = vec![vec![]];
    for _ in 0..len {
        out = out
            .into_iter()
            .flat_map(|s| {
                ops.iter().map(move |op| {
                    let mut t = s.clone();
                    t.push(*op);
                    t
                })
            })
            .collect();
    }
    out
}

#[test]
fn correct_payment_never_double_charges_up_to_four_events() {
    for seq in payment_sequences(4) {
        let mut p = correct::payment::Payment::default();
        for &(s, e) in &seq {
            p.handle(s, event(e));
            assert!(p.captures <= 1 && p.refunds <= p.captures, "{seq:?}");
            assert_eq!(p.balance, p.captures as i64 - p.refunds as i64);
        }
    }
}

#[test]
fn buggy_payment_double_charges_on_a_late_retry() {
    let found = payment_sequences(3).into_iter().find(|seq| {
        let mut p = buggy::payment::Payment::default();
        seq.iter().any(|&(s, e)| {
            p.handle(s, event(e));
            p.captures > 1
        })
    });
    assert!(found.is_some(), "the planted bug should show up");
}
