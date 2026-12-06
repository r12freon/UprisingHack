//! keyboard to 3DS button mapping: the console's buttons for most titles,
//! Action Bindings for Kid Icarus: Uprising.

use winit::keyboard::{KeyCode, PhysicalKey};
use zakuro_core::services::hid::{InputState, PadState};
use zakuro_core::services::prompts::{Input, Label, MouseButton, Prompts};

use crate::bindings::{Action, ActionBindings, Context, Inputs, Source};
use crate::settings::Keys;

/// piles up key state between frames
#[derive(Default)]
pub struct Keyboard {
    keys: Keys,
    buttons: PadState,
    /// the circle pad keys held, up, down, left, right
    circle: [bool; 4],
    /// the C stick's, same deal
    c_stick: [bool; 4],
    touch: Option<(u16, u16)>,
    /// buttons the mouse's buttons hold while it aims.
    mouse_buttons: PadState,
    /// how the mouse tilts the console, see InputState::tilt.
    tilt: [f32; 2],
    /// Kid Icarus's Action Bindings, which then take every key, mouse
    /// button and controller button in place of the console's.
    bindings: Option<ActionBindings>,
    actions: Inputs,
    context: Context,
    /// how far the movement keys lean while walking.
    walk_lean: f32,
    /// the movement keys walk unless Walk is held, which then runs.
    walk_by_default: bool,
    /// a direction tapped twice leans all the way at once, sprinting while
    /// held on the ground; the movement keys ease into the full lean
    /// first.
    sprint_on_double_tap: bool,
    /// frames the movement keys have held a direction, for the warm-up.
    moving_frames: u32,
    /// a double tap started the full lean, until the movement keys are let
    /// go.
    sprinting: bool,
    /// a double tap asked for a dodge, until the frontend takes it.
    dodge: bool,
    /// the frame each direction was last let go of, to spot a double tap.
    released: [Option<u32>; 4],
    /// the frame this keyboard is on, counted as the game asks for input.
    frame: u32,
    /// Wheel Notches waiting to tap their actions, oldest first.
    notches: std::collections::VecDeque<Source>,
    /// the notch tapping now, and the frames left of its tap.
    tapping: Option<(Source, u8)>,
}

/// the frames a Wheel Notch holds its actions down, then lets them go
/// before the next: two each, so a game reading its input every other
/// frame sees every tap.
const TAP_HOLD: u8 = 2;
const TAP_GAP: u8 = 2;
/// the notches that wait at most, so a spun wheel taps a few times, not
/// for seconds after.
const NOTCHES_WAITING: usize = 4;
/// the frames a movement key leans part way before it leans all the way.
/// A key's first frame at the full lean is a ground dash; 0.6 on each
/// axis is under the 0.88 a dash takes, diagonals included (0.85 long).
/// Measured on the ground: 0.6 for five frames and full from the sixth
/// runs without dashing.
const RUN_WARMUP: u32 = 5;
const WARMUP_LEAN: f32 = 0.6;
/// how recently a direction was let go for its next press to count as a
/// double tap: a quarter second at sixty frames a second.
const DOUBLE_TAP: u32 = 15;

impl Keyboard {
    pub fn new(keys: Keys) -> Keyboard {
        Keyboard { keys, ..Keyboard::default() }
    }

    pub fn set_keys(&mut self, keys: Keys) {
        self.keys = keys;
        self.release();
    }

    /// takes input through Action Bindings, or the console's buttons with none.
    pub fn set_bindings(&mut self, bindings: Option<ActionBindings>) {
        if bindings != self.bindings {
            self.bindings = bindings;
            self.release();
        }
    }

    pub fn acting(&self) -> bool {
        self.bindings.is_some()
    }

    /// where the game is, a battle or a Screen, for the actions of the
    /// inputs pressed from now on.
    pub fn set_context(&mut self, context: Context) {
        if self.context != context {
            self.context = context;
            self.forget_sprints();
        }
    }

    /// how far the movement keys lean the circle pad while walking, and
    /// whether they walk by themselves, Walk held then running.
    pub fn set_walk(&mut self, lean: f32, by_default: bool) {
        if self.walk_by_default != by_default {
            self.forget_sprints();
        }
        self.walk_lean = lean;
        self.walk_by_default = by_default;
    }

    /// whether a movement direction tapped twice leans all the way at
    /// once, dashing and sprinting while held on the ground; the keys ease
    /// into the full lean first.
    pub fn set_sprint_on_double_tap(&mut self, on: bool) {
        if self.sprint_on_double_tap != on {
            self.sprint_on_double_tap = on;
            self.forget_sprints();
        }
    }

    /// drops a sprint and the taps that might start one.
    fn forget_sprints(&mut self) {
        self.sprinting = false;
        self.dodge = false;
        self.moving_frames = 0;
        self.released = [None; 4];
    }

    /// takes the dodge a double tap asked for, if it asked for one.
    pub fn take_dodge(&mut self) -> bool {
        std::mem::take(&mut self.dodge)
    }

    /// lets go of everything, when the game stops seeing the keyboard.
    pub fn release(&mut self) {
        self.buttons = PadState::default();
        self.circle = [false; 4];
        self.c_stick = [false; 4];
        self.touch = None;
        self.mouse_buttons = PadState::default();
        self.tilt = [0.0; 2];
        self.actions.release_all();
        self.release_notches();
        self.forget_sprints();
    }

    /// queues a Wheel Notch to tap its actions, when it is bound to any in
    /// a battle.
    pub fn notch(&mut self, source: Source) {
        let Some(bindings) = &self.bindings else { return };
        if self.context != Context::Gameplay || bindings.actions(source, Context::Gameplay).next().is_none() {
            return;
        }
        if self.notches.len() < NOTCHES_WAITING {
            self.notches.push_back(source);
        }
    }

    /// moves the Wheel Notches' taps on a frame, giving the actions a tap
    /// starts. Out of a battle the waiting notches are dropped.
    pub fn step_notches(&mut self) -> Vec<Action> {
        if self.context != Context::Gameplay {
            self.release_notches();
            return Vec::new();
        }
        if let Some((source, left)) = &mut self.tapping {
            *left -= 1;
            if *left == TAP_GAP {
                self.actions.release(*source);
            }
            if *left > 0 {
                return Vec::new();
            }
            self.tapping = None;
        }
        let Some(source) = self.notches.pop_front() else { return Vec::new() };
        self.tapping = Some((source, TAP_HOLD + TAP_GAP));
        self.source(source, true)
    }

    /// drops the waiting notches and lets go of the one tapping.
    pub fn release_notches(&mut self) {
        self.notches.clear();
        if let Some((source, _)) = self.tapping.take() {
            self.actions.release(source);
        }
    }

    /// holds or lets go of a button for a mouse button.
    pub fn mouse_button(&mut self, button: PadState, pressed: bool) {
        self.mouse_buttons.set(button, pressed);
    }

    /// presses or lets go of a key, mouse button or controller button
    /// through the Action Bindings, giving the actions a press starts.
    pub fn source(&mut self, source: Source, pressed: bool) -> Vec<Action> {
        let Some(bindings) = self.bindings.as_ref() else {
            return Vec::new();
        };
        let directions = directions(source, bindings, self.context);
        if !pressed {
            self.actions.release(source);
            for (direction, bound) in directions.into_iter().enumerate() {
                let Some(action) = bound else { continue };
                let held = self.actions.holds(bindings, action, self.context);
                if !held {
                    self.released[direction] = Some(self.frame);
                }
            }
            return Vec::new();
        }
        // a direction let go of and pressed again quickly is a double
        // tap: it leans all the way from rest, which the game takes as a
        // dash and then a sprint on the ground, and as a full lean in the
        // air, where the easing would otherwise hold the press back.
        if self.context == Context::Gameplay {
            let mut tapped = None;
            for (direction, bound) in directions.into_iter().enumerate() {
                let Some(action) = bound else { continue };
                let recent = self.released[direction].is_some_and(|released| {
                    self.frame.wrapping_sub(released) <= DOUBLE_TAP
                });
                let held = self.actions.holds(bindings, action, self.context);
                if recent && !held {
                    tapped = Some(direction);
                    self.released[direction] = None;
                }
            }
            if tapped.is_some() && self.sprint_on_double_tap {
                self.sprinting = true;
                self.dodge = true;
            }
        }
        self.actions.press(bindings, source, self.context)
    }

    /// lets go of the Action Bindings' inputs of one kind.
    pub fn release_where(&mut self, gone: impl Fn(Source) -> bool) {
        self.actions.release_where(gone);
    }

    fn button_for(&self, key: KeyCode) -> Option<PadState> {
        let keys = &self.keys;
        [
            (keys.a, PadState::A),
            (keys.b, PadState::B),
            (keys.x, PadState::X),
            (keys.y, PadState::Y),
            (keys.l, PadState::L),
            (keys.r, PadState::R),
            (keys.start, PadState::START),
            (keys.select, PadState::SELECT),
            (keys.up, PadState::UP),
            (keys.down, PadState::DOWN),
            (keys.left, PadState::LEFT),
            (keys.right, PadState::RIGHT),
            (keys.zl, PadState::ZL),
            (keys.zr, PadState::ZR),
        ]
        .into_iter()
        .find(|&(bound, _)| bound == key)
        .map(|(_, button)| button)
    }

    pub fn key(&mut self, key: PhysicalKey, pressed: bool) -> Vec<Action> {
        let PhysicalKey::Code(code) = key else {
            return Vec::new();
        };
        if self.acting() {
            return self.source(Source::Key(code), pressed);
        }
        if let Some(button) = self.button_for(code) {
            self.buttons.set(button, pressed);
        }
        let circle = [self.keys.circle_up, self.keys.circle_down, self.keys.circle_left, self.keys.circle_right];
        let c_stick = [self.keys.c_up, self.keys.c_down, self.keys.c_left, self.keys.c_right];
        for (held, bound) in self.circle.iter_mut().zip(circle).chain(self.c_stick.iter_mut().zip(c_stick)) {
            if bound == code {
                *held = pressed;
            }
        }
        Vec::new()
    }

    /// records a click on the bottom screen, in screen pixels, or its release
    pub fn touch(&mut self, position: Option<(u16, u16)>) {
        self.touch = position;
    }

    /// records the tilt the mouse gives the console
    pub fn tilt(&mut self, tilt: [f32; 2]) {
        self.tilt = tilt;
    }

    pub fn state(&mut self) -> InputState {
        self.frame = self.frame.wrapping_add(1);
        // holding two opposite keys cancels out, like a real stick would
        let axis = |plus: bool, minus: bool| plus as i8 as f32 - minus as i8 as f32;
        let [up, down, left, right] = self.circle;
        let [c_up, c_down, c_left, c_right] = self.c_stick;
        let mut state = InputState {
            buttons: self.buttons | self.mouse_buttons,
            circle_x: axis(right, left),
            circle_y: axis(up, down),
            c_stick_x: axis(c_right, c_left),
            c_stick_y: axis(c_up, c_down),
            touch: self.touch,
            tilt: self.tilt,
            gyro: [0.0; 3],
        };
        if let Some(bindings) = self.bindings.as_ref() {
            let held = self.actions.held(bindings, self.context);
            state.buttons = held.buttons;
            let moving = held.circle != [0.0, 0.0];
            let gameplay = self.context == Context::Gameplay;
            // a battle eases the keys into the full lean: the ground's
            // dash threshold needs it, and the air gets the same start.
            let easing = gameplay && self.sprint_on_double_tap;
            if !easing || !moving {
                self.sprinting = false;
                self.moving_frames = 0;
            }
            // Walk asks for a walk, in the mode where the keys run.
            if easing && held.walk && !self.walk_by_default {
                self.sprinting = false;
            }
            // a Screen's movement is never shortened
            let walking = gameplay
                && if held.walk {
                    !self.walk_by_default
                } else {
                    self.walk_by_default && !self.sprinting
                };
            [state.circle_x, state.circle_y] = match (walking, easing) {
                (true, _) => {
                    // letting go of Walk runs at once, as it always did
                    if gameplay && moving {
                        self.moving_frames = RUN_WARMUP + 1;
                    }
                    crate::bindings::walk(held.circle, self.walk_lean)
                }
                (false, true) => {
                    if moving {
                        self.moving_frames =
                            self.moving_frames.saturating_add(1);
                    }
                    let full = self.sprinting
                        || self.moving_frames > RUN_WARMUP;
                    match full {
                        true => held.circle,
                        false => held.circle
                            .map(|axis| axis * WARMUP_LEAN),
                    }
                }
                (false, false) => held.circle,
            };
            [state.c_stick_x, state.c_stick_y] = held.c_stick;
        }
        state
    }

    /// whether the Gyro Aim action is held.
    pub fn gyro_held(&self) -> bool {
        self.bindings.as_ref().is_some_and(|bindings| self.actions.held(bindings, self.context).gyro_aim)
    }
}

/// which of the movement directions the source is bound to in context,
/// up, down, left and right, with the action it is bound to.
fn directions(
    source: Source,
    bindings: &ActionBindings,
    context: Context,
) -> [Option<Action>; 4] {
    let mut directions = [None; 4];
    for action in bindings.actions(source, context) {
        if let Some(direction) = action.direction() {
            directions[direction] = Some(action);
        }
    }
    directions
}

/// the console's button symbols as the keys they are on.
pub fn prompts(keys: &Keys) -> Prompts {
    let mut prompts = Prompts::default();
    for (input, key) in [
        (Input::A, keys.a),
        (Input::B, keys.b),
        (Input::X, keys.x),
        (Input::Y, keys.y),
        (Input::L, keys.l),
        (Input::R, keys.r),
        (Input::ZL, keys.zl),
        (Input::ZR, keys.zr),
        (Input::Up, keys.up),
        (Input::Down, keys.down),
        (Input::Left, keys.left),
        (Input::Right, keys.right),
    ] {
        prompts.set(input, Label::Key(cap(key)));
    }
    let together = |keys: &[KeyCode]| Label::Key(keys.iter().map(|&key| cap(key)).collect::<Vec<_>>().join(""));
    prompts.set(Input::DPad, together(&[keys.up, keys.left, keys.down, keys.right]));
    prompts.set(Input::UpDown, together(&[keys.up, keys.down]));
    prompts.set(Input::LeftRight, together(&[keys.left, keys.right]));
    prompts.set(Input::CirclePad, together(&[keys.circle_up, keys.circle_left, keys.circle_down, keys.circle_right]));
    prompts
}

/// how a Kid Icarus Action Binding's key or mouse button looks in a prompt.
pub fn label(source: Source) -> Label {
    match source {
        Source::Key(key) => Label::Key(cap(key)),
        Source::Mouse(winit::event::MouseButton::Left) => Label::Mouse(MouseButton::Left),
        Source::Mouse(winit::event::MouseButton::Right) => Label::Mouse(MouseButton::Right),
        Source::Mouse(winit::event::MouseButton::Middle) => Label::Mouse(MouseButton::Middle),
        Source::Mouse(winit::event::MouseButton::Back) => Label::Mouse(MouseButton::Back),
        Source::Mouse(winit::event::MouseButton::Forward) => Label::Mouse(MouseButton::Forward),
        Source::Wheel(crate::bindings::Wheel::Up) => Label::Mouse(MouseButton::WheelUp),
        Source::Wheel(crate::bindings::Wheel::Down) => Label::Mouse(MouseButton::WheelDown),
        other => Label::Key(other.name()),
    }
}

/// a key's name short enough for a keycap.
fn cap(key: KeyCode) -> String {
    let short = match key {
        KeyCode::ArrowUp => "↑",
        KeyCode::ArrowDown => "↓",
        KeyCode::ArrowLeft => "←",
        KeyCode::ArrowRight => "→",
        KeyCode::Enter | KeyCode::NumpadEnter => "Enter",
        KeyCode::Backspace => "Bksp",
        KeyCode::Space => "Space",
        KeyCode::Escape => "Esc",
        KeyCode::Tab => "Tab",
        KeyCode::ShiftLeft | KeyCode::ShiftRight => "Shift",
        KeyCode::ControlLeft | KeyCode::ControlRight => "Ctrl",
        KeyCode::AltLeft | KeyCode::AltRight => "Alt",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::Comma => ",",
        KeyCode::Period => ".",
        KeyCode::Slash => "/",
        KeyCode::Semicolon => ";",
        KeyCode::Quote => "'",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        _ => return crate::menus::key_name(key).trim_start_matches("Numpad").to_owned(),
    };
    short.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a prompt shows the key a button is bound to, and follows a rebinding.
    #[test]
    fn prompts_follow_the_keys() {
        let mut keys = Keys::default();
        let prompts = super::prompts(&keys);
        assert_eq!(prompts.get(Input::A), &Label::Key("X".into()));
        assert_eq!(prompts.get(Input::DPad), &Label::Key("↑←↓→".into()));
        assert_eq!(prompts.get(Input::CirclePad), &Label::Key("IJKL".into()));
        keys.a = KeyCode::Space;
        assert_eq!(super::prompts(&keys).get(Input::A), &Label::Key("Space".into()));
    }

    /// with Walk held in a battle the movement keys lean as far as Walk
    /// speed says; letting go of Walk leans them all the way.
    #[test]
    fn walk_leans_the_movement_keys_to_its_speed() {
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.set_bindings(Some(ActionBindings::default()));
        keyboard.set_context(Context::Gameplay);
        keyboard.set_walk(0.6, false);
        keyboard.key(PhysicalKey::Code(KeyCode::KeyW), true);
        keyboard.key(PhysicalKey::Code(KeyCode::ShiftLeft), true);
        let state = keyboard.state();
        assert_eq!((state.circle_x, state.circle_y), (0.0, 0.6));
        keyboard.key(PhysicalKey::Code(KeyCode::ShiftLeft), false);
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// walking by default, the movement keys walk by themselves and Walk
    /// held runs; a Screen's movement is never shortened.
    #[test]
    fn walking_by_default_reverses_walk() {
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.set_bindings(Some(ActionBindings::default()));
        keyboard.set_context(Context::Gameplay);
        keyboard.set_walk(0.6, true);
        keyboard.key(PhysicalKey::Code(KeyCode::KeyW), true);
        assert_eq!(keyboard.state().circle_y, 0.6);
        keyboard.key(PhysicalKey::Code(KeyCode::ShiftLeft), true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        keyboard.release();
        keyboard.set_context(Context::Screens);
        keyboard.key(PhysicalKey::Code(KeyCode::KeyW), true);
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// each Wheel Notch in a battle holds its action two frames and lets
    /// go two; a spun wheel taps four times at most, and leaving the battle
    /// drops what waits.
    #[test]
    fn wheel_notches_tap_in_turn() {
        use crate::bindings::Wheel;
        // Wheel Down is Next Power's, the +Control Pad's right
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.set_bindings(Some(ActionBindings::default()));
        keyboard.set_context(Context::Gameplay);
        for _ in 0..6 {
            keyboard.notch(Source::Wheel(Wheel::Down));
        }
        let mut held = Vec::new();
        for _ in 0..20 {
            keyboard.step_notches();
            held.push(keyboard.state().buttons.contains(PadState::RIGHT));
        }
        let taps = held.windows(2).filter(|pair| !pair[0] && pair[1]).count() + held[0] as usize;
        assert_eq!(taps, 4);
        assert_eq!(&held[..8], &[true, true, false, false, true, true, false, false]);
        keyboard.notch(Source::Wheel(Wheel::Down));
        keyboard.step_notches();
        keyboard.set_context(Context::Screens);
        keyboard.step_notches();
        assert!(!keyboard.state().buttons.contains(PadState::RIGHT));
        // out of a battle, and on nothing bound, a notch waits for nothing
        keyboard.notch(Source::Wheel(Wheel::Down));
        keyboard.set_context(Context::Gameplay);
        keyboard.step_notches();
        assert!(!keyboard.state().buttons.contains(PadState::RIGHT));
    }

    #[test]
    fn keys_press_the_buttons_they_are_bound_to() {
        let mut keyboard = Keyboard::new(Keys { a: KeyCode::KeyP, ..Keys::default() });
        keyboard.key(PhysicalKey::Code(KeyCode::KeyP), true);
        assert!(keyboard.state().buttons.contains(PadState::A));
        keyboard.key(PhysicalKey::Code(KeyCode::KeyX), true);
        assert!(!keyboard.state().buttons.contains(PadState::B), "X is no longer bound to anything");
    }

    #[test]
    fn the_c_stick_keys_push_the_c_stick() {
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.key(PhysicalKey::Code(KeyCode::KeyT), true);
        keyboard.key(PhysicalKey::Code(KeyCode::KeyF), true);
        keyboard.key(PhysicalKey::Code(KeyCode::Digit2), true);
        let state = keyboard.state();
        assert_eq!((state.c_stick_x, state.c_stick_y), (-1.0, 1.0));
        assert_eq!((state.circle_x, state.circle_y), (0.0, 0.0));
        assert!(state.buttons.contains(PadState::ZR));
    }

    #[test]
    fn opposite_circle_keys_cancel_out() {
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.key(PhysicalKey::Code(KeyCode::KeyJ), true);
        assert_eq!(keyboard.state().circle_x, -1.0);
        keyboard.key(PhysicalKey::Code(KeyCode::KeyL), true);
        assert_eq!(keyboard.state().circle_x, 0.0);
        keyboard.release();
        assert_eq!(keyboard.state().circle_x, 0.0);
    }

    /// a keyboard in a battle, with the sprint setting on and the movement
    /// keys running.
    fn battle() -> Keyboard {
        let mut keyboard = Keyboard::new(Keys::default());
        keyboard.set_bindings(Some(ActionBindings::default()));
        keyboard.set_context(Context::Gameplay);
        keyboard.set_sprint_on_double_tap(true);
        keyboard.set_walk(0.5, false);
        keyboard
    }

    fn press(keyboard: &mut Keyboard, key: KeyCode, pressed: bool) {
        keyboard.key(PhysicalKey::Code(key), pressed);
    }

    /// one press leans part way for five frames, then runs: the game takes
    /// the full lean from rest as a dash, which one press must not ask for.
    #[test]
    fn the_movement_keys_warm_up_into_a_run() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        for frame in 1..=RUN_WARMUP {
            assert_eq!(keyboard.state().circle_y, WARMUP_LEAN, "frame {frame}");
        }
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// in the air one press warms up just as it does on the ground: the
    /// air has no dash to keep it under, but the keys start the same.
    #[test]
    fn the_air_warms_up_into_a_run() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        for frame in 1..=RUN_WARMUP {
            assert_eq!(keyboard.state().circle_y, WARMUP_LEAN, "frame {frame}");
        }
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// in the air too a double tap leans all the way from rest at once,
    /// rather than waiting out the warm-up.
    #[test]
    fn the_air_double_tap_leans_at_once() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, WARMUP_LEAN);
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// a direction let go of and pressed again quickly leans all the way
    /// from rest at once, which the game takes as a dash and then a sprint.
    #[test]
    fn a_double_tap_sprints_at_once() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, WARMUP_LEAN);
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        // the sprint holds while the key stays down
        assert_eq!(keyboard.state().circle_y, 1.0);
        assert!(keyboard.take_dodge());
        assert!(!keyboard.take_dodge(), "one dodge a tap");
    }

    /// a second press after the tap window is no double tap: it warms up
    /// like the first.
    #[test]
    fn a_slow_second_press_only_warms_up() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        keyboard.state();
        press(&mut keyboard, KeyCode::KeyW, false);
        for _ in 0..=DOUBLE_TAP {
            keyboard.state();
        }
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, WARMUP_LEAN);
        assert!(!keyboard.take_dodge());
    }

    /// the tap is the direction's, not the key's: tapping another key of
    /// another direction is no double tap.
    #[test]
    fn a_tap_of_another_direction_does_not_sprint() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        keyboard.state();
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyA, true);
        assert_eq!(keyboard.state().circle_x, -WARMUP_LEAN);
        assert!(!keyboard.take_dodge());
    }

    /// Walk held asks for a walk, and a double tap does not overrule it.
    #[test]
    fn walk_keeps_a_double_tap_to_a_walk() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::ShiftLeft, true);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 0.5);
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 0.5);
    }

    /// walking by default, a double tap still asks for the sprint.
    #[test]
    fn walking_by_default_a_double_tap_sprints() {
        let mut keyboard = battle();
        keyboard.set_walk(0.5, true);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 0.5);
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// with the sprint setting off the keys lean all the way at once as
    /// they always did, double tap or not.
    #[test]
    fn off_the_sprint_setting_the_keys_lean_at_once() {
        let mut keyboard = battle();
        keyboard.set_sprint_on_double_tap(false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        assert!(!keyboard.take_dodge());
    }

    /// a Screen's movement is never shortened nor eased.
    #[test]
    fn a_screens_movement_never_warms_up() {
        let mut keyboard = battle();
        keyboard.set_context(Context::Screens);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
    }

    /// letting go of the movement keys ends the sprint, and after the tap
    /// window the next press warms up again.
    #[test]
    fn letting_go_ends_the_sprint() {
        let mut keyboard = battle();
        press(&mut keyboard, KeyCode::KeyW, true);
        keyboard.state();
        press(&mut keyboard, KeyCode::KeyW, false);
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, 1.0);
        press(&mut keyboard, KeyCode::KeyW, false);
        for _ in 0..=DOUBLE_TAP {
            keyboard.state();
        }
        press(&mut keyboard, KeyCode::KeyW, true);
        assert_eq!(keyboard.state().circle_y, WARMUP_LEAN);
    }
}
