//! An agent's interactive avatar: a local illustrated Portrait Pack when
//! installed (e.g. for the main agent), or an organic Kuro liquid-ink blob
//! with cursor pull, harmonic voice ripples, and luminous tracking eyes.

pub mod blink;
mod blob;
pub mod look;
pub mod pack;
pub mod rig;
mod shapes;
pub mod stage;

pub use look::Look;
pub use rig::{Mood, Pose, Rig};

use std::{f32::consts::TAU, time::Duration};

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, ElementId, Hsla, IntoElement, ObjectFit,
    ParentElement as _, PathBuilder, PathStyle, Pixels, Rems, RenderOnce, Rgba, SharedString,
    StrokeOptions, Styled as _, StyledImage as _, Transform, Window, canvas, div, img, rgb, rgba,
};
use look::{PLAIN, RENOA, Tile};
use lyon_tessellation::{LineCap, LineJoin, math::vector};

use crate::theme::{Palette, u};

/// A face `size` across: the agent wearing its look as a Stylized Bust, or
/// Renoa's own on the main agent's paper tile with her star.
#[derive(IntoElement)]
pub struct Face {
    look: Option<Look>,
    primary: bool,
    mood: Mood,
    blinking: bool,
    pose: Pose,
    palette: Palette,
    size: Rems,
}

impl Face {
    pub fn new(look: Option<Look>, primary: bool, palette: Palette, size: Rems) -> Self {
        Self {
            look,
            primary,
            mood: Mood::Resting,
            blinking: false,
            pose: Pose::default(),
            palette,
            size,
        }
    }

    pub const fn mood(mut self, mood: Mood) -> Self {
        self.mood = mood;
        self
    }

    /// Shuts the eyes for a blink.
    pub const fn blinking(mut self, blinking: bool) -> Self {
        self.blinking = blinking;
        self
    }

    /// Supplies a live 2.5D pose (cursor look-at, hair sway, poke, voice viseme).
    pub const fn pose(mut self, pose: Pose) -> Self {
        self.pose = pose;
        self
    }

    /// The face as it sits on screen, gently bobbing while working. `id` names
    /// it among its siblings.
    pub fn alive(self, id: impl Into<SharedString>) -> AnyElement {
        let working = self.mood == Mood::Working;
        let size = self.size;
        let held = div().relative().size(size).flex_none().child(self);
        if !working {
            return held.into_any_element();
        }
        let lift = size * BOB_LIFT;
        held.with_animation(
            ElementId::Name(format!("{}-bob", id.into()).into()),
            Animation::new(BOB_EVERY).repeat().with_max_fps(BOB_FPS),
            move |held, t| held.top(-lift * (t * TAU).sin().abs()),
        )
        .into_any_element()
    }
}

/// A bob needs no more frames than this a second.
const BOB_FPS: f32 = 30.;

/// How long a working face takes to bob twice.
const BOB_EVERY: Duration = Duration::from_millis(2800);

/// How high a working face bobs, as a part of its size.
const BOB_LIFT: f32 = 0.06;

impl RenderOnce for Face {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let size = self.size;
        let corner = size * 0.22;
        if self.primary
            && let Some(pack) = pack::primary_pack()
        {
            return self.render_pack(&pack, corner);
        }
        div()
            .size(size)
            .flex_none()
            .rounded(corner)
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| self.paint(bounds, window),
                )
                .size_full(),
            )
    }
}

impl Face {
    /// Renders a local multi-frame illustrated Portrait Pack with smooth
    /// breathing, subtle cursor-tracking parallax, talking nods, poke bounce,
    /// and a pulsing crimson-gold voice aura + floating embers on larger views.
    fn render_pack(self, pack: &pack::PortraitPack, corner: Rems) -> gpui_kit::Div {
        let size = self.size;
        let pose = self.pose;
        let mood = self.mood;
        let frame = pack.frame_for(mood, self.blinking, pose).clone();
        let active_motion =
            pose.breath_s > 0. || pose.poke > 0. || pose.head_x != 0. || pose.head_y != 0.;
        let breath_y = if active_motion {
            (pose.breath_s * 2.1).sin() * 0.012
        } else {
            0.
        };
        let talk_nod = if mood == Mood::Talking {
            (pose.breath_s * 7.4).sin() * pose.voice.open * 0.014
        } else {
            0.
        };
        let bounce = rig::poke_bounce(pose.poke) * 0.012;
        let shift_x = size * (pose.head_x * 0.028);
        let shift_y = size * (pose.head_y * 0.020 + breath_y + talk_nod - bounce);
        let overscan = if active_motion { 1.08 } else { 1.0 };
        let offset = size * ((1.0 - overscan) * 0.5);

        div()
            .relative()
            .size(size)
            .flex_none()
            .rounded(corner)
            .overflow_hidden()
            .child(
                img(frame)
                    .absolute()
                    .left(offset + shift_x)
                    .top(offset + shift_y)
                    .size(size * overscan)
                    .object_fit(ObjectFit::Cover),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint_pack_overlay(bounds, mood, pose, window),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
    }
    /// The tile's colour: paper for the main agent, its own for any other, a
    /// quiet grey before the Host has said.
    fn tile(&self) -> Rgba {
        if self.primary {
            return rgb(0xf4f2eb);
        }
        let Some(look) = self.look else {
            return self.palette.chat_user.to_rgb();
        };
        match look.tile {
            Tile::Clay => self.palette.clay,
            Tile::Cobalt => self.palette.cobalt,
            Tile::Ochre => self.palette.ochre,
        }
        .to_rgb()
    }

    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        let side = f32::from(bounds.size.width.min(bounds.size.height));
        let unit = side / 100.;
        let origin = vector(f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let tile = self.tile();
        let worn = if self.primary {
            RENOA
        } else {
            self.look.unwrap_or(PLAIN)
        };
        let mut pen = Pen {
            place: Transform::scale(unit, unit).then_translate(origin),
            unit,
            finest: 1. / window.scale_factor(),
            window,
        };
        blob::paint(
            &mut pen,
            worn,
            self.primary,
            self.mood,
            self.blinking,
            self.pose,
            tile,
            side >= 44.,
        );
    }
}

/// Paints shapes given in the board's units into the face's bounds.
pub(super) struct Pen<'a> {
    window: &'a mut Window,
    /// From the board's units to the window's pixels.
    place: Transform,
    /// Pixels to a unit.
    unit: f32,
    /// The thinnest line worth drawing: one of the screen's pixels.
    finest: f32,
}

impl Pen<'_> {
    pub(super) fn fill<R>(&mut self, color: Rgba, shape: impl FnOnce(&mut PathBuilder) -> R) {
        self.fill_at(Transform::identity(), color, shape);
    }

    pub(super) fn fill_at<R>(
        &mut self,
        at: Transform,
        color: Rgba,
        shape: impl FnOnce(&mut PathBuilder) -> R,
    ) {
        self.paint(PathBuilder::fill(), at, color, shape);
    }

    /// Strokes `shape` with a round-capped line `width` units wide.
    pub(super) fn stroke<R>(
        &mut self,
        width: f32,
        color: Rgba,
        shape: impl FnOnce(&mut PathBuilder) -> R,
    ) {
        self.stroke_at(Transform::identity(), width, color, shape);
    }

    pub(super) fn stroke_at<R>(
        &mut self,
        at: Transform,
        width: f32,
        color: Rgba,
        shape: impl FnOnce(&mut PathBuilder) -> R,
    ) {
        let width = (width * self.unit).max(self.finest);
        let line = StrokeOptions {
            line_width: width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        self.paint(
            PathBuilder::fill().with_style(PathStyle::Stroke(line)),
            at,
            color,
            shape,
        );
    }

    fn paint<R>(
        &mut self,
        mut builder: PathBuilder,
        at: Transform,
        color: Rgba,
        shape: impl FnOnce(&mut PathBuilder) -> R,
    ) {
        shape(&mut builder);
        builder.transform(at.then(&self.place));
        if let Ok(path) = builder.build() {
            self.window.paint_path(path, Hsla::from(color));
        }
    }
}

/// Paints subtle crimson-gold voice aura and drifting lantern embers over an
/// active Portrait Pack on medium/large views (skipped on tiny sidebar icons).
fn paint_pack_overlay(bounds: Bounds<Pixels>, mood: Mood, pose: Pose, window: &mut Window) {
    let side = f32::from(bounds.size.width.min(bounds.size.height));
    if side < 72. {
        return;
    }
    let unit = side / 100.;
    let origin = vector(f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let mut pen = Pen {
        place: Transform::scale(unit, unit).then_translate(origin),
        unit,
        finest: 1. / window.scale_factor(),
        window,
    };

    let glow = match mood {
        Mood::Talking => pose.voice.open,
        Mood::Listening => 0.35 + pose.voice.open,
        Mood::Resting | Mood::Working => pose.poke * 0.7,
    };
    if glow > 0.05 {
        let ring_color = rgba(0xf2a84000 | ((glow.clamp(0., 1.) * 190.) as u32));
        pen.stroke(1.6 + glow * 2.0, ring_color, |b| {
            shapes::round_rect(b, (1.5, 1.5), (97., 97.), 21.);
        });
    }

    if pose.breath_s > 0. {
        let count = if mood == Mood::Talking { 7 } else { 4 };
        for i in 0..count {
            let fi = i as f32;
            let speed = 6. + fi * 1.9 + pose.voice.open * 7.;
            let x = (fi * 17. + (pose.breath_s * 1.4 + fi).sin() * 5.).rem_euclid(94.) + 3.;
            let y = 100. - (pose.breath_s * speed + fi * 21.).rem_euclid(104.);
            let alpha = ((0.18 + pose.voice.open * 0.34) * (y / 100.).clamp(0., 1.) * 255.) as u32;
            let base = if i % 2 == 0 { 0xffc35500 } else { 0xef4b5a00 };
            let r = 0.65 + (i % 3) as f32 * 0.28;
            pen.fill(rgba(base | alpha.min(255)), |b| {
                shapes::ellipse(b, (x, y), (r, r));
            });
        }
    }
}

/// Renoa's five-pointed star badge at `size` units across.
pub(crate) fn star(size: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let side = f32::from(bounds.size.width.min(bounds.size.height));
            let unit = side / 13.5;
            let centre = vector(
                f32::from(bounds.origin.x) + side * 0.5,
                f32::from(bounds.origin.y) + side * 0.54,
            );
            let mut builder = PathBuilder::fill();
            shapes::trace(&mut builder, shapes::STAR);
            builder.transform(Transform::scale(unit, unit).then_translate(centre));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(u(size))
    .flex_none()
    .into_any_element()
}
