//! Shared project/tag HSV wheel with exact RGB hexadecimal entry.
use std::{cell::Cell, rc::Rc};
use gpui::{Bounds, Entity, EventEmitter, MouseButton, MouseMoveEvent, PathBuilder, Point, Subscription, canvas, point};
use ui::prelude::*;
use crate::text_input::{Changed, Mode, Submitted, TextInput};

pub(crate) struct ColorChanged(pub Option<String>);

fn normalize_hex(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
}

fn hsv_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h.rem_euclid(1.) * 6.;
    let c = v.clamp(0., 1.) * s.clamp(0., 1.);
    let x = c * (1. - (h.rem_euclid(2.) - 1.).abs());
    let m = v.clamp(0., 1.) - c;
    let rgb = match h as u32 {
        0 => [c, x, 0.], 1 => [x, c, 0.], 2 => [0., c, x],
        3 => [0., x, c], 4 => [x, 0., c], _ => [c, 0., x],
    };
    rgb.map(|n| ((n + m) * 255.).round().clamp(0., 255.) as u8)
}

fn rgb_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let [r,g,b] = rgb.map(|n| f32::from(n) / 255.);
    let v = r.max(g).max(b);
    let delta = v - r.min(g).min(b);
    let s = if v == 0. { 0. } else { delta / v };
    let h = if delta == 0. { 0. } else if v == r {
        ((g - b) / delta).rem_euclid(6.) / 6.
    } else if v == g { ((b-r)/delta+2.)/6. } else { ((r-g)/delta+4.)/6. };
    (h,s,v)
}

fn hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let n = u32::from_str_radix(normalize_hex(hex)?.strip_prefix('#')?,16).ok()?;
    Some([(n>>16) as u8,(n>>8) as u8,n as u8])
}
fn rgb_hex([r,g,b]: [u8; 3]) -> String { format!("#{r:02X}{g:02X}{b:02X}") }
fn paint_color([r,g,b]: [u8; 3]) -> gpui::Hsla {
    gpui::rgb((u32::from(r)<<16)|(u32::from(g)<<8)|u32::from(b)).into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control { Wheel, Value }

pub(crate) struct CustomColorPicker {
    hex: Entity<TextInput>,
    hue: f32,
    saturation: f32,
    value: f32,
    drag: Option<Control>,
    wheel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    value_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<ColorChanged> for CustomColorPicker {}

impl CustomColorPicker {
    pub(crate) fn new(color: Option<&str>, cx: &mut Context<Self>) -> Self {
        let hex = cx.new(|cx| TextInput::new(Mode::SingleLine, "#RRGGBB", cx));
        let subscriptions = vec![
            cx.subscribe(&hex, |this, _, _: &Changed, cx| this.hex_changed(cx)),
            cx.subscribe(&hex, |this, _, _: &Submitted, cx| this.hex_changed(cx)),
        ];
        let mut picker = Self {
            hex, hue: 0., saturation: 0., value: 1., drag: None,
            wheel_bounds: Rc::new(Cell::new(None)),
            value_bounds: Rc::new(Cell::new(None)),
            _subscriptions: subscriptions,
        };
        picker.set_color(color, cx);
        picker
    }
    pub(crate) fn set_color(&mut self, color: Option<&str>, cx: &mut Context<Self>) {
        self.drag = None;
        (self.hue,self.saturation,self.value) = color.and_then(hex_rgb).map(rgb_hsv).unwrap_or((0.,0.,1.));
        self.hex.update(cx, |input,cx| input.set_text(color.unwrap_or("").to_owned(),cx));
        cx.notify();
    }
    pub(crate) fn valid(&self, cx: &App) -> bool {
        let text = self.hex.read(cx).text();
        text.trim().is_empty() || normalize_hex(text).is_some()
    }
    fn hex_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.hex.read(cx).text().trim().to_owned();
        if text.is_empty() {
            cx.emit(ColorChanged(None));
        } else if let Some(hex) = normalize_hex(&text) {
            if let Some(rgb) = hex_rgb(&hex) {
                (self.hue,self.saturation,self.value) = rgb_hsv(rgb);
                cx.emit(ColorChanged(Some(hex)));
            }
        }
        cx.notify();
    }
    fn pick(&mut self, control: Control, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = match control { Control::Wheel => self.wheel_bounds.get(), Control::Value => self.value_bounds.get() };
        let Some(bounds) = bounds else { return };
        match control {
            Control::Wheel => {
                let center = bounds.center();
                let x = f32::from(pos.x-center.x);
                let y = f32::from(pos.y-center.y);
                let radius = f32::from(bounds.size.width.min(bounds.size.height))/2.;
                if radius <= 0. { return; }
                self.hue = (y.atan2(x)/std::f32::consts::TAU).rem_euclid(1.);
                self.saturation = (x.hypot(y)/radius).clamp(0.,1.);
            }
            Control::Value => {
                let height = f32::from(bounds.size.height);
                if height <= 0. { return; }
                self.value = (1.-f32::from(pos.y-bounds.top())/height).clamp(0.,1.);
            }
        }
        let hex = rgb_hex(hsv_rgb(self.hue,self.saturation,self.value));
        self.hex.update(cx,|input,cx| input.set_text(hex.clone(),cx));
        cx.emit(ColorChanged(Some(hex)));
        cx.notify();
    }
}
impl Render for CustomColorPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (hue,sat,value) = (self.hue,self.saturation,self.value);
        let wb = self.wheel_bounds.clone();
        let vb = self.value_bounds.clone();
        let wheel = canvas(
            move |bounds,_,_| wb.set(Some(bounds)),
            move |bounds,(),window,_| {
                let center = bounds.center();
                let radius = bounds.size.width.min(bounds.size.height)/2.;
                const ANGLES: usize = 96;
                const RINGS: usize = 12;
                for ring in 0..RINGS {
                    let r0=radius*(ring as f32/RINGS as f32);
                    let r1=radius*((ring+1) as f32/RINGS as f32);
                    for i in 0..ANGLES {
                        let a=i as f32/ANGLES as f32*std::f32::consts::TAU;
                        let b=(i+1) as f32/ANGLES as f32*std::f32::consts::TAU;
                        let p=|r: Pixels,angle:f32| point(center.x+r*angle.cos(),center.y+r*angle.sin());
                        let mut path=PathBuilder::fill();
                        path.move_to(p(r0,a));path.line_to(p(r1,a));path.line_to(p(r1,b));path.line_to(p(r0,b));path.close();
                        if let Ok(path)=path.build() {
                            window.paint_path(path,paint_color(hsv_rgb((i as f32+0.5)/ANGLES as f32,(ring as f32+0.5)/RINGS as f32,1.)));
                        }
                    }
                }
                let angle=hue*std::f32::consts::TAU;
                let marker=point(center.x+radius*sat*angle.cos(),center.y+radius*sat*angle.sin());
                window.paint_quad(gpui::fill(Bounds::new(marker-point(px(5.),px(5.)),gpui::size(px(10.),px(10.))),gpui::black()).corner_radii(px(5.)));
                window.paint_quad(gpui::fill(Bounds::new(marker-point(px(3.),px(3.)),gpui::size(px(6.),px(6.))),gpui::white()).corner_radii(px(3.)));
            },
        ).size_full();
        let brightness=canvas(
            move |bounds,_,_| vb.set(Some(bounds)),
            move |bounds,(),window,_| {
                const STEPS:usize=64;
                let step=bounds.size.height/STEPS as f32;
                for i in 0..STEPS {
                    let y=bounds.top()+step*i as f32;
                    let rect=Bounds::new(point(bounds.left(),y),gpui::size(bounds.size.width,step));
                    window.paint_quad(gpui::fill(rect,paint_color(hsv_rgb(hue,sat,1.-i as f32/(STEPS-1) as f32))));
                }
                let y=bounds.top()+bounds.size.height*(1.-value);
                window.paint_quad(gpui::fill(Bounds::new(point(bounds.left(),y-px(1.)),gpui::size(bounds.size.width,px(3.))),gpui::white()));
            },
        ).size_full();
        let current=hsv_rgb(hue,sat,value);
        let invalid=!self.valid(cx);
        let control=|kind,cx:&mut Context<Self>| {
            div().id(if kind==Control::Wheel {"custom-color-wheel"} else {"custom-color-value"})
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left,cx.listener(move |this,event:&gpui::MouseDownEvent,_,cx|{
                    this.drag=Some(kind);this.pick(kind,event.position,cx);cx.stop_propagation();
                }))
                .on_mouse_move(cx.listener(move |this,event:&MouseMoveEvent,_,cx|{
                    if event.pressed_button==Some(MouseButton::Left)&&this.drag==Some(kind) {
                        this.pick(kind,event.position,cx);
                    } else if event.pressed_button!=Some(MouseButton::Left) { this.drag=None; }
                }))
                .on_mouse_up(MouseButton::Left,cx.listener(|this,_,_,_| this.drag=None))
        };
        v_flex().w(px(208.)).gap_2()
            .child(h_flex().gap_3()
                .child(control(Control::Wheel,cx).size(px(148.)).child(wheel))
                .child(control(Control::Value,cx).w(px(20.)).h(px(148.)).child(brightness)))
            .child(h_flex().gap_2()
                .child(div().size(px(24.)).rounded(px(4.)).border_1().border_color(theme.colors().border).bg(paint_color(current)))
                .child(div().w(px(124.)).h(px(30.)).px_2().flex().items_center().rounded(px(4.)).border_1()
                    .border_color(if invalid {theme.status().error} else {theme.colors().border})
                    .child(self.hex.clone())))
            .child(Label::new(format!("RGB  {}, {}, {}",current[0],current[1],current[2])).size(LabelSize::Small).color(Color::Muted))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_color_hex_validation_and_rgb_roundtrip() {
        assert_eq!(normalize_hex("  #a1b2c3 "),Some("#A1B2C3".into()));
        assert_eq!(normalize_hex("a1b2c3"),Some("#A1B2C3".into()));
        for invalid in ["#ABC","#FF00GG","#12345678","é12345",""] {assert_eq!(normalize_hex(invalid),None);}
        for rgb in [[0,0,0],[255,255,255],[255,0,0],[0,255,0],[0,0,255],[19,127,201],[160,45,205]] {
            let (h,s,v)=rgb_hsv(rgb);assert_eq!(hsv_rgb(h,s,v),rgb);assert_eq!(hex_rgb(&rgb_hex(rgb)),Some(rgb));
        }
    }
}
