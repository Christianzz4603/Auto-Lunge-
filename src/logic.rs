//! The swapping decisions, free of the game so they can be tested.

/// Ticks the quick item must be held before jabbing, so the game has applied
/// its attack speed and the spear's is gone.
pub const SETTLE_TICKS: u32 = 2;
/// Uses left at which the spear is no longer used, with protection on.
pub const SPARE_USES: u32 = 5;
/// Food below this cannot lunge (outside creative).
pub const MIN_FOOD: i32 = 7;

/// Ticks without an attack press before the spear goes back in your hand.
pub const IDLE_TICKS: u32 = 30;

/// One hotbar slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slot {
    pub id: Option<String>,
    /// Lunge level, 0 when the item has none.
    pub lunge: u32,
    /// Durability already used up.
    pub damage: u32,
}

impl Slot {
    pub fn is_lunge_spear(&self, protect: bool) -> bool {
        self.is_spear() && self.lunge > 0 && !(protect && nearly_broken(self))
    }

    pub fn is_spear(&self) -> bool {
        self.id.as_deref().is_some_and(|id| id.ends_with("_spear"))
    }
}

/// Total uses of a vanilla spear.
pub fn durability(id: &str) -> Option<u32> {
    Some(match id.strip_prefix("minecraft:")? {
        "wooden_spear" => 59,
        "stone_spear" => 131,
        "copper_spear" => 190,
        "iron_spear" => 250,
        "golden_spear" => 32,
        "diamond_spear" => 1561,
        "netherite_spear" => 2031,
        _ => return None,
    })
}

fn nearly_broken(slot: &Slot) -> bool {
    slot.id
        .as_deref()
        .and_then(durability)
        .is_some_and(|max| max.saturating_sub(slot.damage) <= SPARE_USES)
}

#[derive(Debug, PartialEq)]
pub enum Spear {
    Ready(usize),
    /// Only nearly broken ones, and they are protected.
    Worn,
    Missing,
}

/// The highest-level Lunge spear in the hotbar.
pub fn pick_spear(bar: &[Slot; 9], protect: bool) -> Spear {
    let lunging = || {
        bar.iter()
            .enumerate()
            .filter(|(_, s)| s.is_spear() && s.lunge > 0)
    };
    lunging()
        .filter(|(_, s)| !(protect && nearly_broken(s)))
        // Highest level; the leftmost of equals.
        .max_by_key(|(i, s)| (s.lunge, 9 - i))
        .map(|(i, _)| Spear::Ready(i))
        .unwrap_or_else(|| {
            if lunging().next().is_some() {
                Spear::Worn
            } else {
                Spear::Missing
            }
        })
}

/// How slowly an item recharges the next jab: lower is better.
fn rank(slot: &Slot) -> u8 {
    const SLOW: [&str; 5] = ["_sword", "_axe", "_pickaxe", "_shovel", "_hoe"];
    match slot.id.as_deref() {
        None => 0,
        Some(id) if SLOW.iter().any(|s| id.ends_with(s)) => 2,
        Some("minecraft:trident" | "minecraft:mace") => 2,
        Some(_) => 1,
    }
}

/// The slot to wait in between jabs: an empty one, else a plain item, else a
/// weapon or tool. Never a spear. `preferred` wins a tie.
pub fn pick_filler(bar: &[Slot; 9], preferred: usize) -> Option<usize> {
    (0..9)
        .filter(|&i| !bar[i].is_spear())
        .min_by_key(|&i| (rank(&bar[i]), i != preferred, i))
}

/// Lunges asked for with the attack button.
#[derive(Clone, Copy, Debug, Default)]
pub struct Chain {
    queued: bool,
    idle: u32,
}

impl Chain {
    /// Takes this tick's input. None once you have stopped pressing, else
    /// whether a jab is wanted.
    pub fn input(&mut self, pressed: bool, held: bool) -> Option<bool> {
        // One press is one lunge; mashing does not pile up more than one.
        self.queued |= pressed;
        if self.queued || held {
            self.idle = 0;
        } else {
            self.idle += 1;
        }
        (self.idle <= IDLE_TICKS).then_some(self.queued || held)
    }

    pub fn jabbed(&mut self) {
        self.queued = false;
    }
}

/// Where one run of lunges stands.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    /// The slot to give back.
    pub original: usize,
    /// The slot this mod last selected; anything else means you took over.
    pub expected: usize,
    /// Ticks spent in the quick slot.
    held: u32,
    jabbed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    /// Select the spear and attack on this same tick.
    Jab(usize),
    /// Go to the quick slot and recharge.
    Wait(usize),
    Stay,
}

impl Run {
    pub fn start(original: usize, selected: usize, holding_spear: bool) -> Self {
        Run {
            original,
            expected: selected,
            // Anything but a spear has already had time to take effect.
            held: if holding_spear { 0 } else { SETTLE_TICKS },
            jabbed: false,
        }
    }

    /// `ready`: charged and allowed to lunge. `busy`: an item is being used.
    pub fn next(&self, spear: usize, filler: usize, ready: bool, busy: bool) -> Step {
        if ready && !busy && !self.jabbed && self.held >= SETTLE_TICKS {
            Step::Jab(spear)
        } else if self.expected != filler && !busy {
            Step::Wait(filler)
        } else {
            Step::Stay
        }
    }

    pub fn jabbed_with(&mut self, spear: usize) {
        self.expected = spear;
        self.jabbed = true;
    }

    pub fn waiting_on(&mut self, filler: usize) {
        self.expected = filler;
        self.held = 0;
        self.jabbed = false;
    }

    pub fn stayed(&mut self) {
        self.held = self.held.saturating_add(1);
        self.jabbed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Slot {
        Slot {
            id: Some(id.into()),
            ..Slot::default()
        }
    }

    fn spear(id: &str, lunge: u32, damage: u32) -> Slot {
        Slot {
            id: Some(id.into()),
            lunge,
            damage,
        }
    }

    fn full() -> [Slot; 9] {
        std::array::from_fn(|_| item("minecraft:diamond_sword"))
    }

    #[test]
    fn picks_the_strongest_lunge_spear() {
        let mut bar = full();
        assert_eq!(pick_spear(&bar, true), Spear::Missing);
        bar[1] = spear("minecraft:iron_spear", 0, 0);
        assert_eq!(pick_spear(&bar, true), Spear::Missing);
        bar[2] = spear("minecraft:iron_spear", 1, 0);
        bar[5] = spear("minecraft:netherite_spear", 3, 0);
        bar[6] = spear("minecraft:netherite_spear", 3, 0);
        assert_eq!(pick_spear(&bar, true), Spear::Ready(5));
    }

    #[test]
    fn leaves_a_nearly_broken_spear_alone() {
        let mut bar = full();
        bar[0] = spear("minecraft:golden_spear", 3, 27);
        assert_eq!(pick_spear(&bar, true), Spear::Worn);
        assert_eq!(pick_spear(&bar, false), Spear::Ready(0));
        bar[0].damage = 26;
        assert_eq!(pick_spear(&bar, true), Spear::Ready(0));
    }

    #[test]
    fn waits_in_the_quickest_slot() {
        let mut bar = full();
        assert_eq!(pick_filler(&bar, 4), Some(4));
        bar[7] = item("minecraft:bread");
        assert_eq!(pick_filler(&bar, 4), Some(7));
        bar[8] = Slot::default();
        assert_eq!(pick_filler(&bar, 7), Some(8));
    }

    #[test]
    fn never_waits_on_a_spear() {
        let bar: [Slot; 9] = std::array::from_fn(|_| spear("minecraft:iron_spear", 1, 0));
        assert_eq!(pick_filler(&bar, 0), None);
    }

    /// Plays ticks with a quick item that takes `recharge` ticks to charge.
    #[test]
    fn repeats_as_soon_as_the_quick_item_recharges() {
        let (spear, filler, recharge) = (0, 1, 5);
        let mut run = Run::start(3, 3, false);
        let mut ticker = 100;
        let mut jabs = Vec::new();
        for tick in 0..30 {
            match run.next(spear, filler, ticker >= recharge, false) {
                Step::Jab(slot) => {
                    // The swap: the jab goes out while the old item is charged.
                    assert!(ticker >= recharge);
                    run.jabbed_with(slot);
                    jabs.push(tick);
                    ticker = 0;
                }
                Step::Wait(slot) => {
                    run.waiting_on(slot);
                    ticker = 0;
                }
                Step::Stay => run.stayed(),
            }
            ticker += 1;
        }
        assert_eq!(jabs, [0, 6, 12, 18, 24]);
    }

    /// Switching back before the player updates saves the extra tick.
    #[test]
    fn swapping_back_on_the_jab_tick_is_one_tick_faster() {
        let (spear, filler, recharge) = (0, 1, 5);
        let mut run = Run::start(3, 3, false);
        let mut ticker = 100;
        let mut jabs = Vec::new();
        for tick in 0..21 {
            match run.next(spear, filler, ticker >= recharge, false) {
                Step::Jab(slot) => {
                    run.jabbed_with(slot);
                    jabs.push(tick);
                    ticker = 0;
                    run.waiting_on(filler);
                }
                Step::Wait(slot) => {
                    run.waiting_on(slot);
                    ticker = 0;
                }
                Step::Stay => run.stayed(),
            }
            ticker += 1;
        }
        assert_eq!(jabs, [0, 5, 10, 15, 20]);
    }

    #[test]
    fn one_press_is_one_lunge() {
        let mut chain = Chain::default();
        assert_eq!(chain.input(true, false), Some(true));
        // Still wanted while the quick item recharges.
        assert_eq!(chain.input(false, false), Some(true));
        chain.jabbed();
        assert_eq!(chain.input(false, false), Some(false));
    }

    #[test]
    fn holding_keeps_lunging_and_letting_go_ends_it() {
        let mut chain = Chain::default();
        for _ in 0..100 {
            assert_eq!(chain.input(false, true), Some(true));
            chain.jabbed();
        }
        for _ in 0..IDLE_TICKS {
            assert_eq!(chain.input(false, false), Some(false));
        }
        assert_eq!(chain.input(false, false), None);
    }

    #[test]
    fn starting_on_the_spear_swaps_away_first() {
        let run = Run::start(0, 0, true);
        assert_eq!(run.next(0, 1, true, false), Step::Wait(1));
    }

    #[test]
    fn leaves_the_hand_alone_while_you_use_an_item() {
        let run = Run::start(3, 3, false);
        assert_eq!(run.next(0, 1, true, true), Step::Stay);
    }
}
