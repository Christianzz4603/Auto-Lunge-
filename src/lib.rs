//! Auto Lunge, client side: attribute swapping with your own hotbar and attack
//! key. The game takes a jab's recharge from the item held on the last tick, so
//! jabbing on the same tick as switching from a quick item skips the spear's
//! long cooldown while still using its Lunge.

mod logic;

use logic::{Chain, Run, Slot, Spear, Step};
use mod_api::{
    ClientHost, ClientSetupContext, ClientSetupEvent, ClientTickPreEvent, Command, Component,
    DrawContext, Flow, GuiLayerPlacement, Hooks, HostSide, InteractionAttempt, InteractionKey,
    InteractionKeyMappingTriggeredEvent, KeyRegistration, ModKeyMappingRef, PlayerRef, PlayerTickPreEvent,
    RegisterClientCommandsEvent, RegisterGuiLayersEvent, Registrar, RegistrationContext,
    SettingKey, SettingSpec, SettingValue, Tag, Text,
};
use std::sync::{Arc, Mutex};

const MOD_ID: &str = "auto_lunge";

/// Reads the Lunge level off a stack.
struct LungeLevel;

impl Component for LungeLevel {
    type Value = u32;
    fn id(&self) -> &str {
        "minecraft:enchantments"
    }
    fn decode(&self, value: &Tag) -> Option<u32> {
        match value.get("minecraft:lunge") {
            Some(Tag::Int(level)) => u32::try_from(*level).ok(),
            _ => None,
        }
    }
    fn encode(&self, value: u32) -> Tag {
        Tag::Int(value as i32)
    }
}

#[derive(Default, Clone, Copy)]
struct Keys {
    enabled: Option<SettingKey>,
    hold: Option<SettingKey>,
    protect: Option<SettingKey>,
    slot_back: Option<SettingKey>,
    attack_button: Option<SettingKey>,
    only_spear: Option<SettingKey>,
    hud: Option<SettingKey>,
    lunge_key: Option<ModKeyMappingRef>,
}

#[derive(Default)]
struct State {
    keys: Keys,
    /// Switched on by the key in press mode, or by `/lunge`.
    toggled: bool,
    /// You changed slot: wait until the key is let go.
    yielded: bool,
    run: Option<Run>,
    /// Set while the attack button is doing the lunging.
    chain: Option<Chain>,
    /// The attack button was down last tick.
    was_down: bool,
    /// This tick already counted a new press.
    saw_press: bool,
    /// A tap too short to be seen held down, caught by the attack hook.
    tapped: bool,
    /// Our own jab is on its way and must not be cancelled.
    own_jab: bool,
    /// The game accepted our jab this tick.
    jab_seen: bool,
    /// Where to go as soon as the jab is out.
    swap_back: Option<usize>,
    /// Attack presses belong to the lunge swap, not to the held item.
    intercept: bool,
    hud: Option<(String, bool)>,
}

#[derive(Default)]
pub struct AutoLunge {
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn hotbar(host: &dyn ClientHost, player: PlayerRef) -> [Slot; 9] {
    player
        .with_inventory(host, |inv| {
            std::array::from_fn(|i| {
                let Some(stack) = inv.get(i as u32) else {
                    return Slot::default();
                };
                Slot {
                    id: stack.item().id(host).map(str::to_owned),
                    lunge: stack.get(&LungeLevel).unwrap_or(0),
                    damage: stack.damage(),
                }
            })
        })
        .unwrap_or_else(|| std::array::from_fn(|_| Slot::default()))
}

fn select(host: &mut dyn ClientHost, slot: usize) -> bool {
    host.select_hotbar_slot(slot as u8).is_ok()
}

fn jab(host: &mut dyn ClientHost) {
    if let Ok(attack) = host.vanilla_key_mapping("key.attack") {
        let _ = attack.click(host);
    }
}

impl State {
    fn flag(&self, host: &dyn ClientHost, key: Option<SettingKey>) -> bool {
        key.and_then(|k| host.setting_bool(k).ok()).unwrap_or(true)
    }

    /// Stops lunging and gives the slot back, unless you have moved off it.
    /// An attack-button run always puts the spear back in your hand.
    fn stop(&mut self, host: &mut dyn ClientHost, player: PlayerRef) {
        let tapped = self.chain.take().is_some();
        if let Some(run) = self.run.take()
            && (tapped || self.flag(host, self.keys.slot_back))
            && player.selected_slot(host) == Some(run.expected)
        {
            select(host, run.original);
        }
    }

    /// Whether the R key or `/lunge` is asking for non-stop lunging.
    fn auto_wanted(&mut self, host: &mut dyn ClientHost) -> bool {
        let hold = self.flag(host, self.keys.hold);
        let mut down = false;
        if let Some(key) = self.keys.lunge_key {
            while key.consume_click(host) == Ok(true) {
                if !hold {
                    self.toggled = !self.toggled;
                }
            }
            down = hold && key.is_down(host) == Ok(true);
        }
        self.toggled || down
    }

    fn blocked(host: &dyn ClientHost, player: PlayerRef) -> Option<&'static str> {
        let entity = player.entity();
        let creative = player.is_creative(host) == Some(true);
        if entity.vehicle(host).is_some() {
            Some("Can't lunge while riding")
        } else if entity.is_in_water(host) == Some(true) {
            Some("Can't lunge in water")
        } else if host.living(entity).and_then(|l| l.is_gliding(host)) == Some(true) {
            Some("Can't lunge while gliding")
        } else if !creative && player.food(host).is_some_and(|f| f.level < logic::MIN_FOOD) {
            Some("Too hungry to lunge")
        } else {
            None
        }
    }

    /// Leaves the spear on the same tick as the jab, before the player updates,
    /// so the recharge starts one tick sooner. Without an accepted jab the next
    /// tick's `Step::Wait` does it instead.
    fn swap_after_jab(&mut self, host: &mut dyn ClientHost) {
        if !std::mem::take(&mut self.jab_seen) {
            return;
        }
        if let (Some(slot), Some(mut run)) = (self.swap_back.take(), self.run)
            && select(host, slot)
        {
            run.waiting_on(slot);
            self.run = Some(run);
        }
    }

    fn tick(&mut self, host: &mut dyn ClientHost) {
        self.hud = None;
        self.own_jab = false;
        self.jab_seen = false;
        self.swap_back = None;
        self.intercept = false;
        let down = host
            .vanilla_key_mapping("key.attack")
            .is_ok_and(|key| key.is_down(host) == Ok(true));
        self.saw_press = down && !std::mem::replace(&mut self.was_down, down);
        self.was_down = down;
        let pressed = std::mem::take(&mut self.tapped) || self.saw_press;
        let Some(player) = host.local_player() else {
            self.run = None;
            self.chain = None;
            self.toggled = false;
            return;
        };
        if host.is_paused() {
            return;
        }

        let enabled = self.flag(host, self.keys.enabled);
        let auto = self.auto_wanted(host) && enabled;
        if !auto {
            self.yielded = false;
            self.toggled = false;
        }
        if !enabled {
            self.stop(host, player);
            return;
        }
        if !host.playing() {
            if !auto {
                self.stop(host, player);
            }
            return;
        }
        if self.yielded {
            return;
        }

        let Some(selected) = player.selected_slot(host) else {
            return;
        };
        if self.run.is_some_and(|r| r.expected != selected) {
            self.run = None;
            self.chain = None;
            self.toggled = false;
            self.yielded = auto;
            return;
        }

        let bar = hotbar(host, player);
        let protect = self.flag(host, self.keys.protect);
        // With the attack button: whatever you hold, unless limited to spears.
        let only_spear = self
            .keys
            .only_spear
            .is_some_and(|k| host.setting_bool(k) == Ok(true));
        let tapping = !auto
            && self.flag(host, self.keys.attack_button)
            && (self.chain.is_some()
                || (self.run.is_none() && (!only_spear || bar[selected].is_lunge_spear(protect))));
        if !auto && !tapping {
            self.stop(host, player);
            return;
        }

        if !tapping {
            self.chain = None;
        }
        let original = self.run.map_or(selected, |r| r.original);
        // The spear you are holding, else the best one in the hotbar.
        let spear = if tapping && bar[original].is_lunge_spear(protect) {
            Spear::Ready(original)
        } else {
            logic::pick_spear(&bar, protect)
        };
        // A press goes straight back to what you were holding.
        let filler = if tapping && !bar[original].is_spear() {
            Some(original)
        } else {
            logic::pick_filler(&bar, original)
        };
        let blocked = Self::blocked(host, player);
        let busy = host.local_item_use().is_some();

        let problem = match (&spear, filler) {
            (Spear::Worn, _) => Some("Lunge spear is about to break"),
            (Spear::Missing, _) => Some("No Lunge spear in hotbar"),
            (_, None) => Some("Keep a slot without a spear"),
            _ => blocked,
        };
        // With the attack button, a problem leaves your presses to the game.
        if tapping && problem.is_some() {
            self.stop(host, player);
            if pressed {
                self.hud = problem.map(|why| (why.to_owned(), true));
            }
            return;
        }
        let (Spear::Ready(spear), Some(filler)) = (spear, filler) else {
            self.hud = problem.map(|why| (why.to_owned(), true));
            self.stop(host, player);
            return;
        };

        let mut wanted = true;
        if tapping {
            self.intercept = true;
            // Eating or blocking: the button is not asking for anything.
            let (pressed, held) = (pressed && !busy, down && !busy);
            if self.chain.is_none() && !pressed {
                return;
            }
            let mut chain = self.chain.unwrap_or_default();
            let Some(jab_wanted) = chain.input(pressed, held) else {
                self.stop(host, player);
                return;
            };
            wanted = jab_wanted;
            self.chain = Some(chain);
        }
        self.hud = Some(match blocked {
            Some(why) => (why.to_owned(), true),
            None => ("Lunging".to_owned(), false),
        });

        let charged = player
            .attack_strength_scale(host, 0.0)
            .is_some_and(|s| s >= 1.0);
        let ready = wanted && blocked.is_none() && charged;
        // A charged spear already in hand can jab straight away.
        let settling = bar[selected].is_spear() && !charged;
        let mut run = self
            .run
            .unwrap_or_else(|| Run::start(original, selected, settling));
        match run.next(spear, filler, ready, busy) {
            // Switch and attack on the same tick: this is the swap.
            Step::Jab(slot) => {
                if select(host, slot) {
                    run.jabbed_with(slot);
                    if let Some(chain) = self.chain.as_mut() {
                        chain.jabbed();
                    }
                    self.own_jab = true;
                    self.swap_back = Some(filler);
                    jab(host);
                }
            }
            Step::Wait(slot) => {
                if select(host, slot) {
                    run.waiting_on(slot);
                }
            }
            Step::Stay => run.stayed(),
        }
        self.run = Some(run);
    }
}

fn draw_hud(state: &Mutex<State>, host: &dyn ClientHost, draw: &mut dyn DrawContext) {
    let (setting, line) = {
        let state = lock(state);
        (state.keys.hud, state.hud.clone())
    };
    if setting.is_some_and(|k| host.setting_bool(k) == Ok(false)) {
        return;
    }
    let Some((line, warning)) = line else {
        return;
    };
    let [width, height] = draw.size();
    let x = (width - draw.text_width(&line)) / 2.0;
    let colour = if warning { 0xFFFF5555 } else { 0xFF55FF55 };
    draw.text(&line, [x, height / 2.0 + 26.0], colour, true);
}

#[mod_api::sunrise_mod]
impl Hooks for AutoLunge {
    fn register(&self, registrar: &mut dyn Registrar, _context: &RegistrationContext) {
        let mut add = |spec: SettingSpec| registrar.register_setting(spec).ok();
        let keys = Keys {
            enabled: add(SettingSpec::toggle("enabled", "Auto Lunge", true)),
            hold: add(SettingSpec::toggle("hold", "Hold the key to lunge", true)
                .tooltip("On: lunges while the key is held. Off: press to start, press to stop.")),
            protect: add(SettingSpec::toggle(
                "protect_spear",
                "Stop before the spear breaks",
                true,
            )),
            slot_back: add(SettingSpec::toggle(
                "slot_back",
                "Return to previous slot",
                true,
            )),
            attack_button: add(SettingSpec::toggle(
                "attack_button",
                "Attack button lunge swaps",
                true,
            )
            .tooltip("Attack/break does a lunge swap: tap for one, hold or mash for more.")),
            only_spear: add(SettingSpec::toggle(
                "only_holding_spear",
                "Only while holding a spear",
                false,
            )
            .tooltip("Off: attack/break lunge swaps from any item and returns to it.")),
            hud: add(SettingSpec::toggle("hud", "On-screen status", true)),
            lunge_key: None,
        };
        registrar.register_key_mapping(
            KeyRegistration::new("lunge", "key.keyboard.r").label("Auto Lunge"),
        );
        lock(&self.state).keys = keys;
    }

    fn client_setup(&self, host: &mut dyn ClientSetupContext, _event: &mut ClientSetupEvent) {
        lock(&self.state).keys.lunge_key = host.mod_key_mapping(MOD_ID, "lunge").ok();
    }

    fn register_gui_layers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterGuiLayersEvent<'_>,
    ) {
        let state = Arc::clone(&self.state);
        event.layers.register(
            "auto_lunge:status".into(),
            GuiLayerPlacement::AboveAll,
            Box::new(move |host, draw| {
                draw_hud(&state, host, draw);
            }),
        );
    }

    fn register_client_commands(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        let state = Arc::clone(&self.state);
        event
            .commands
            .push(Command::new("lunge").executes_client(move |host, _| {
                let on = {
                    let mut state = lock(&state);
                    state.toggled = !state.toggled;
                    state.yielded = false;
                    state.toggled
                };
                let word = if on { "started" } else { "stopped" };
                let _ = host.chat_line(Text::literal(format!("Auto Lunge {word}")));
                Some(1)
            }));
        let state = Arc::clone(&self.state);
        event
            .commands
            .push(Command::new("lungeattack").executes_client(move |host, _| {
                let key = lock(&state).keys.attack_button?;
                let on = !host.setting_bool(key).unwrap_or(true);
                let _ = host.set_setting(key, SettingValue::Toggle(on));
                let what = if on { "lunge swaps" } else { "is normal" };
                let _ = host.chat_line(Text::literal(format!("Attack/break {what}")));
                Some(1)
            }));
    }

    /// While the attack button drives the lunging, your own presses must not
    /// punch with the held item: that would restart its recharge.
    fn interaction_key_mapping_triggered(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        let mut state = lock(&self.state);
        if event.key != InteractionKey::Attack {
            return Flow::Continue;
        }
        if std::mem::take(&mut state.own_jab) {
            state.jab_seen = true;
            return Flow::Continue;
        }
        if !state.intercept {
            return Flow::Continue;
        }
        if event.attempt == InteractionAttempt::Press && !state.saw_press {
            state.tapped = true;
        }
        event.swing_hand = false;
        Flow::Cancel
    }

    fn player_tick_pre(&self, host: HostSide<'_>, event: &mut PlayerTickPreEvent) {
        let HostSide::Client(host) = host else {
            return;
        };
        if host.local_player() == Some(event.player) {
            lock(&self.state).swap_after_jab(host);
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        lock(&self.state).tick(host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_lunge_level() {
        let levels = Tag::compound([("minecraft:lunge", Tag::Int(3))]);
        assert_eq!(LungeLevel.decode(&levels), Some(3));
        let other = Tag::compound([("minecraft:sharpness", Tag::Int(3))]);
        assert_eq!(LungeLevel.decode(&other), None);
    }
}
