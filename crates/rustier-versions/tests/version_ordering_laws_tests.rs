use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use rustier_versions::{
    BigUint, ConstraintReconciliation, Item, Tag, Version, VersionConstraint, VersionInterval,
};

const SEED: u64 = 20261031;

const PARTS: &[&str] = &[
    "0",
    "1",
    "2",
    "10",
    "a",
    "b",
    "alpha",
    "beta",
    "rc",
    "m",
    "final",
    "ga",
    "sp",
    "snapshot",
    "dev",
    "pre",
    "foo",
    "x",
    "min",
    "max",
    "*",
    "00",
    "0000000001",
    "2147483648",
    "",
];
const SEPARATORS: &[&str] = &[".", "-", "_", "+", ""];

const POOL_SIZE: usize = 250;
const TRIPLE_COUNT: usize = 10_000;
const SHUFFLE_COUNT: usize = 50;
const INTERVAL_COUNT: usize = 10_000;
const MERGE_COUNT: usize = 5_000;

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() % (bound as u64)) as usize
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn pick<'a>(&mut self, values: &'a [&'a str]) -> &'a str {
        values[self.next_usize(values.len())]
    }

    fn shuffle<T>(&mut self, mut items: Vec<T>) -> Vec<T> {
        for i in (1..items.len()).rev() {
            let j = self.next_usize(i + 1);
            items.swap(i, j);
        }
        items
    }
}

fn gen_repr(rng: &mut Rng, max_parts: usize) -> String {
    let mut b = String::from(rng.pick(PARTS));
    let count = 1 + rng.next_usize(max_parts);
    for _ in 1..count {
        b.push_str(rng.pick(SEPARATORS));
        b.push_str(rng.pick(PARTS));
    }
    b
}

fn gen_version(rng: &mut Rng, max_parts: usize) -> Version {
    Version::new(gen_repr(rng, max_parts))
}

fn gen_related(rng: &mut Rng, prefix: &str) -> Version {
    if rng.next_usize(8) == 0 {
        Version::new(prefix)
    } else {
        Version::new(format!(
            "{prefix}{}{}",
            rng.pick(SEPARATORS),
            gen_repr(rng, 3)
        ))
    }
}

fn pool(rng: &mut Rng) -> Vec<Version> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(POOL_SIZE);
    for _ in 0..POOL_SIZE {
        let v = gen_version(rng, 5);
        if seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out
}

fn same_bound(a: Option<&Version>, b: Option<&Version>) -> bool {
    match (a, b) {
        (Some(a0), Some(b0)) => a0.compare_semantic(b0) == Ordering::Equal,
        (None, None) => true,
        _ => false,
    }
}

fn same_interval(a: &VersionInterval, b: &VersionInterval) -> bool {
    same_bound(a.from.as_ref(), b.from.as_ref())
        && same_bound(a.to.as_ref(), b.to.as_ref())
        && a.from_included == b.from_included
        && a.to_included == b.to_included
}

fn check_transitivity<F>(
    a: &Version,
    b: &Version,
    c: &Version,
    name: &str,
    cmp: F,
) -> Option<String>
where
    F: Fn(&Version, &Version) -> Ordering,
{
    let orders = [
        (a, b, c),
        (a, c, b),
        (b, a, c),
        (b, c, a),
        (c, a, b),
        (c, b, a),
    ];
    for (x, y, z) in orders {
        if cmp(x, y) != Ordering::Greater
            && cmp(y, z) != Ordering::Greater
            && cmp(x, z) == Ordering::Greater
        {
            return Some(format!(
                "{name}: {:?}, {:?}, {:?} are ordered, but not their ends",
                x.as_str(),
                y.as_str(),
                z.as_str()
            ));
        }
        if cmp(x, y) == Ordering::Equal
            && cmp(y, z) == Ordering::Equal
            && cmp(x, z) != Ordering::Equal
        {
            return Some(format!(
                "{name}: {:?}, {:?}, {:?} are equivalent in a row, but not their ends",
                x.as_str(),
                y.as_str(),
                z.as_str()
            ));
        }
    }
    None
}

fn gen_interval(rng: &mut Rng) -> VersionInterval {
    let prefix = gen_repr(rng, 2);
    let mut bound = || {
        if rng.next_usize(5) == 0 {
            None
        } else {
            Some(gen_related(rng, &prefix))
        }
    };
    let (from, to) = match (bound(), bound()) {
        (Some(a), Some(b)) if a.compare_semantic(&b) == Ordering::Greater => (Some(b), Some(a)),
        other => other,
    };
    let from_inc = from.is_some() && rng.next_bool();
    let to_inc = to.is_some() && rng.next_bool();
    VersionInterval::new(from, to, from_inc, to_inc)
}

fn hash_of(v: &Version) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[test]
fn compare_laws() {
    // reflexivity
    let mut rng = Rng(SEED);
    for a in pool(&mut rng) {
        assert_eq!(a.cmp(&Version::new(a.as_str())), Ordering::Equal);
    }

    // antisymmetry & consistentWithEquals
    let mut rng = Rng(SEED);
    let p = pool(&mut rng);
    for a in &p {
        for b in &p {
            assert_eq!(a.cmp(b), b.cmp(a).reverse());
            assert_eq!(a.cmp(b) == Ordering::Equal, a == b);
        }
    }

    // transitivity
    let mut rng = Rng(SEED);
    for _ in 0..TRIPLE_COUNT {
        let prefix = gen_repr(&mut rng, 3);
        let a = gen_related(&mut rng, &prefix);
        let b = gen_related(&mut rng, &prefix);
        let c = gen_related(&mut rng, &prefix);
        if let Some(msg) = check_transitivity(&a, &b, &c, "compare", Version::cmp) {
            panic!("{msg}");
        }
    }
}

#[test]
fn compare_semantic_laws() {
    let mut rng = Rng(SEED);
    let p = pool(&mut rng);
    for a in &p {
        for b in &p {
            assert_eq!(a.compare_semantic(b), b.compare_semantic(a).reverse());
        }
    }

    let mut rng = Rng(SEED);
    for _ in 0..TRIPLE_COUNT {
        let prefix = gen_repr(&mut rng, 3);
        let a = gen_related(&mut rng, &prefix);
        let b = gen_related(&mut rng, &prefix);
        let c = gen_related(&mut rng, &prefix);
        if let Some(msg) =
            check_transitivity(&a, &b, &c, "compare_semantic", Version::compare_semantic)
        {
            panic!("{msg}");
        }
    }
}

#[test]
fn compare_refines_compare_semantic() {
    let check = |a: &Version, b: &Version| {
        let total = a.cmp(b);
        let semantic = a.compare_semantic(b);
        assert!(
            semantic == Ordering::Equal || total == semantic,
            "{:?} vs {:?}: compare={total:?}, compare_semantic={semantic:?}",
            a.as_str(),
            b.as_str()
        );
    };

    let mut rng = Rng(SEED);
    let p = pool(&mut rng);
    for a in &p {
        for b in &p {
            check(a, b);
        }
    }

    let mut rng = Rng(SEED);
    for _ in 0..TRIPLE_COUNT {
        let prefix = gen_repr(&mut rng, 3);
        let a = gen_related(&mut rng, &prefix);
        let b = gen_related(&mut rng, &prefix);
        let _c = gen_related(&mut rng, &prefix);
        check(&a, &b);
    }
}

#[test]
fn hash_consistency() {
    let mut rng = Rng(SEED);
    let p = pool(&mut rng);
    for a in &p {
        assert_eq!(hash_of(a), hash_of(&Version::new(a.as_str())));
        for b in &p {
            if a == b {
                assert_eq!(hash_of(a), hash_of(b));
            }
        }
    }
}

#[test]
fn sorted_stability() {
    let mut rng = Rng(SEED);
    let versions = pool(&mut rng);
    let mut expected = versions.clone();
    expected.sort();
    let expected_reprs: Vec<&str> = expected.iter().map(Version::as_str).collect();

    for _ in 0..SHUFFLE_COUNT {
        let mut shuffled = rng.shuffle(versions.clone());
        shuffled.sort();
        let actual_reprs: Vec<&str> = shuffled.iter().map(Version::as_str).collect();
        assert_eq!(actual_reprs, expected_reprs);
    }
}

#[test]
fn interval_contains_law() {
    let mut rng = Rng(SEED);
    for _ in 0..INTERVAL_COUNT {
        let itv = gen_interval(&mut rng);
        let v = match itv.from.as_ref().or(itv.to.as_ref()) {
            Some(base) => gen_related(&mut rng, base.as_str()),
            None => gen_version(&mut rng, 5),
        };

        let above_from = itv.from.as_ref().is_none_or(|from| {
            let cmp = v.compare_semantic(from);
            cmp == Ordering::Greater || (cmp == Ordering::Equal && itv.from_included)
        });
        let below_to = itv.to.as_ref().is_none_or(|to| {
            let cmp = to.compare_semantic(&v);
            cmp == Ordering::Greater || (cmp == Ordering::Equal && itv.to_included)
        });
        assert_eq!(
            itv.contains(&v),
            above_from && below_to,
            "{}.contains({:?})",
            itv.repr(),
            v.as_str()
        );
    }
}

#[test]
fn merge_commutativity_with_empty_bounds() {
    let mut rng = Rng(SEED);
    for _ in 0..MERGE_COUNT {
        let count = 2 + rng.next_usize(3);
        let intervals: Vec<VersionInterval> = (0..count)
            .map(|_| {
                let itv = gen_interval(&mut rng);
                let from = if rng.next_usize(4) == 0 {
                    Some(Version::zero())
                } else {
                    itv.from
                };
                let to = if rng.next_usize(4) == 0 {
                    Some(Version::zero())
                } else {
                    itv.to
                };
                VersionInterval::new(
                    from.clone(),
                    to.clone(),
                    itv.from_included && from.is_some(),
                    itv.to_included && to.is_some(),
                )
            })
            .collect();

        let twins: Vec<VersionInterval> = intervals
            .iter()
            .filter(|_| rng.next_bool())
            .map(|itv| {
                let from = itv.from.clone().filter(|v| !v.as_str().is_empty());
                let to = itv.to.clone().filter(|v| !v.as_str().is_empty());
                VersionInterval::new(
                    from.clone(),
                    to.clone(),
                    itv.from_included && from.is_some(),
                    itv.to_included && to.is_some(),
                )
            })
            .collect();

        let constraints: Vec<VersionConstraint> = intervals
            .into_iter()
            .chain(twins)
            .map(|itv| VersionConstraint::from_parts(itv, None, None))
            .collect();
        let shuffled = rng.shuffle(constraints.clone());

        let first = VersionConstraint::merge(&constraints);
        let second = VersionConstraint::merge(&shuffled);
        match (first, second) {
            (Some(a), Some(b)) => assert!(
                same_interval(a.interval(), b.interval()),
                "mismatch: {} vs {}",
                a.interval().repr(),
                b.interval().repr()
            ),
            (None, None) => {}
            (a, b) => panic!("mismatch: {a:?} vs {b:?}"),
        }
    }
}

#[test]
fn typed_lookups_follow_numeric_order() {
    let versions = BTreeSet::from([Version::new("2"), Version::new("10")]);
    let numbers = BTreeSet::from([BigUint::from(2u32), BigUint::from(10u32)]);
    for n in [2u32, 10] {
        assert!(versions.contains(&Version::new(n.to_string())));
        assert!(numbers.contains(&BigUint::from(n)));
    }
    assert_eq!(versions.first().unwrap().as_str(), "2");
    assert_eq!(numbers.first().unwrap().as_str(), "2");
}

fn check_component_order<T: Ord + Hash + std::fmt::Debug>(values: &[T]) {
    let mut ordered = BTreeSet::new();
    let mut hashed = HashSet::new();
    for a in values {
        assert_eq!(ordered.insert(a), hashed.insert(a), "{a:?}");
        for b in values {
            assert_eq!(a.cmp(b).is_eq(), a == b, "{a:?}, {b:?}");
            assert_eq!(a.cmp(b), b.cmp(a).reverse());
            for c in values {
                if a <= b && b <= c {
                    assert!(a <= c, "{a:?}, {b:?}, {c:?}");
                }
            }
        }
    }
}

#[test]
fn tag_and_item_order_matches_structural_equality() {
    let tags = ["rc", "cr", "foo", "FOO", "", "ga", "final", "dev", "rc"].map(Tag::new);
    check_component_order(&tags);
    let mut items = vec![
        Item::Min,
        Item::Number(-1),
        Item::empty(),
        Item::BigNumber(BigUint::zero()),
        Item::Number(1),
        Item::BigNumber(BigUint::from(1u32)),
        Item::build_metadata("a"),
        Item::build_metadata("b"),
        Item::Max,
    ];
    items.extend(tags.map(Item::Tag));
    check_component_order(&items);
}

#[test]
fn component_tie_breakers_do_not_change_version_semantics() {
    for (a, b) in [
        (Item::tag("rc"), Item::tag("cr")),
        (Item::tag("foo"), Item::tag("FOO")),
        (Item::Number(1), Item::BigNumber(BigUint::from(1u32))),
        (Item::empty(), Item::tag("")),
        (Item::build_metadata("a"), Item::build_metadata("b")),
    ] {
        assert_eq!(Version::list_compare(&[a], &[b]), Ordering::Equal);
    }

    let interval = VersionInterval::parse("[1-rc1,1-rc2)").unwrap();
    assert!(interval.contains(&Version::new("1-cr1")));
    assert!(!interval.contains(&Version::new("1-cr2")));
    let winner = ConstraintReconciliation::Default
        .reconcile(&[
            VersionConstraint::new("1-rc1"),
            VersionConstraint::new("1-cr2"),
        ])
        .unwrap();
    assert_eq!(winner.preferred(), Some(&Version::new("1-cr2")));
}
