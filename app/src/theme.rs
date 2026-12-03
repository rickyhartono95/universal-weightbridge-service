//! Tampilan: palet warna, ukuran huruf, dan potongan tampilan yang dipakai berulang.
//!
//! Dikumpulkan di satu tempat supaya warna dan jarak tidak tersebar sebagai angka ajaib di
//! dalam kode layar. Semua layar memakai palet yang sama, sehingga mengganti tema cukup
//! mengganti satu sumber.

use eframe::egui::{self, Color32, FontId, Rounding, Stroke, TextStyle};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub card_alt: Color32,
    pub border: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub err: Color32,
}

impl Palette {
    /// Tema gelap: dipakai sebagai default karena angka besar lebih mudah dibaca di layar
    /// pabrik yang sering menghadap cahaya, dan lebih enak dilihat lama.
    pub fn dark() -> Self {
        Self {
            bg: Color32::from_rgb(0x0f, 0x11, 0x15),
            panel: Color32::from_rgb(0x16, 0x1a, 0x21),
            card: Color32::from_rgb(0x1c, 0x21, 0x2b),
            card_alt: Color32::from_rgb(0x22, 0x28, 0x33),
            border: Color32::from_rgb(0x2c, 0x34, 0x42),
            text: Color32::from_rgb(0xe9, 0xee, 0xf6),
            dim: Color32::from_rgb(0x9a, 0xa7, 0xb8),
            accent: Color32::from_rgb(0x3b, 0x82, 0xf6),
            accent_soft: Color32::from_rgba_unmultiplied(0x3b, 0x82, 0xf6, 0x14),
            ok: Color32::from_rgb(0x22, 0xc5, 0x5e),
            warn: Color32::from_rgb(0xf5, 0x9e, 0x0b),
            err: Color32::from_rgb(0xef, 0x44, 0x44),
        }
    }

    pub fn light() -> Self {
        Self {
            bg: Color32::from_rgb(0xf3, 0xf5, 0xf9),
            panel: Color32::from_rgb(0xff, 0xff, 0xff),
            card: Color32::from_rgb(0xff, 0xff, 0xff),
            card_alt: Color32::from_rgb(0xf7, 0xf9, 0xfc),
            border: Color32::from_rgb(0xd6, 0xdd, 0xe8),
            text: Color32::from_rgb(0x18, 0x20, 0x2d),
            dim: Color32::from_rgb(0x4f, 0x5c, 0x6e),
            accent: Color32::from_rgb(0x1d, 0x4e, 0xd8),
            accent_soft: Color32::from_rgba_unmultiplied(0x1d, 0x4e, 0xd8, 0x14),
            ok: Color32::from_rgb(0x15, 0x80, 0x3d),
            warn: Color32::from_rgb(0xb4, 0x53, 0x09),
            err: Color32::from_rgb(0xb9, 0x1c, 0x1c),
        }
    }
}

/// Pasang palet + ukuran huruf + jarak ke konteks egui.
pub fn apply(ctx: &egui::Context, dark: bool) {
    let p = if dark { Palette::dark() } else { Palette::light() };
    let mut style = (*ctx.style()).clone();

    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(21.0)),
        (TextStyle::Body, FontId::proportional(15.0)),
        (TextStyle::Button, FontId::proportional(15.0)),
        (TextStyle::Small, FontId::proportional(12.5)),
        (TextStyle::Monospace, FontId::monospace(14.0)),
    ]
    .into();

    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.menu_margin = egui::Margin::same(8.0);

    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.override_text_color = Some(p.text);
    visuals.panel_fill = p.panel;
    visuals.window_fill = p.panel;
    visuals.extreme_bg_color = p.card_alt;
    visuals.faint_bg_color = p.card_alt;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.selection.bg_fill = p.accent.gamma_multiply(0.55);
    visuals.selection.stroke = Stroke::new(1.0_f32, p.text);
    visuals.hyperlink_color = p.accent;

    let widgets = &mut visuals.widgets;
    for (widget, fill) in [
        (&mut widgets.noninteractive, p.card_alt),
        (&mut widgets.inactive, p.card),
        (&mut widgets.hovered, p.card_alt),
        (&mut widgets.active, p.card_alt),
        (&mut widgets.open, p.card_alt),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0_f32, p.border);
        widget.fg_stroke = Stroke::new(1.0_f32, p.text);
        widget.rounding = Rounding::same(8.0);
    }
    style.visuals = visuals;

    ctx.set_style(style);
}

/// Kotak isi (kartu) dengan sudut membulat dan garis tepi tipis.
pub fn card(p: &Palette) -> egui::Frame {
    egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::same(16.0))
}

/// Kartu selebar panel. Tanpa ini lebar kartu mengikuti isinya, sehingga tiap bagian
/// tampak berbeda lebar — rapi di kode, berantakan di layar.
pub fn card_full<R>(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card(p)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn card_alt(p: &Palette) -> egui::Frame {
    egui::Frame::none()
        .fill(p.card_alt)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::symmetric(12.0, 10.0))
}

/// Label kecil berwarna redup, dipakai sebagai keterangan di atas nilai.
pub fn label(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .size(11.5)
            .color(p.dim)
            .strong(),
    );
}

/// Lencana status berbentuk pil.
pub fn pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::none()
        .fill(bg)
        .rounding(Rounding::same(999.0))
        .inner_margin(egui::Margin::symmetric(11.0, 4.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(12.5).strong().color(fg));
        });
}

/// Satu sel "keterangan → nilai" untuk grid informasi.
pub fn kv(ui: &mut egui::Ui, p: &Palette, key: &str, value: &str, value_color: Option<Color32>) {
    egui::Frame::none()
        .fill(p.card_alt)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::symmetric(12.0, 9.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(120.0));
            label(ui, p, key);
            ui.add_space(2.0);
            let mut text = egui::RichText::new(value).size(14.0);
            if looks_numeric(value) {
                text = text.monospace();
            }
            if let Some(color) = value_color {
                text = text.color(color);
            }
            ui.label(text);
        });
}

/// Angka, alamat, dan kode lebih mudah dibandingkan bila memakai huruf monospace;
/// kalimat biasa justru jadi terlalu lebar (dan tadi terpotong di kartu sempit).
fn looks_numeric(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | '/' | '—' | '‑' | '-' | ' ' | '+'))
}

/// Tombol tab pada bilah atas.
///
/// Tab aktif ditandai dua hal sekaligus — latar berwarna dan garis bawah — supaya
/// penanda posisi tidak bergantung pada warna saja (WCAG 1.4.1).
pub fn tab(ui: &mut egui::Ui, p: &Palette, active: bool, text: &str) -> bool {
    let label = egui::RichText::new(text)
        .size(14.5)
        .strong()
        .color(if active { p.text } else { p.dim });
    let resp = ui.add(
        egui::Button::new(label)
            .fill(if active { p.accent_soft } else { Color32::TRANSPARENT })
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(8.0))
            .min_size(egui::vec2(0.0, 34.0)),
    );
    if active {
        let r = resp.rect;
        ui.painter().line_segment(
            [
                egui::pos2(r.left() + 10.0, r.bottom() + 4.0),
                egui::pos2(r.right() - 10.0, r.bottom() + 4.0),
            ],
            Stroke::new(3.0_f32, p.accent),
        );
    }
    resp.clicked()
}

/// Lencana keadaan dengan titik warna dan teks yang menempel — dipakai di header.
///
/// Digambar manual, bukan dengan `ui.horizontal`: di dalam layout `right_to_left`
/// layout anak ikut terbalik dan melebar memenuhi sisa lebar, sehingga lencana
/// menutupi tombol di sebelahnya.
pub fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::proportional(12.5),
        color,
    );
    let pad_x = 12.0_f32;
    let dot = 8.0_f32;
    let gap = 7.0_f32;
    let width = pad_x * 2.0 + dot + gap + galley.size().x;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::hover());

    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(999.0), color.gamma_multiply(0.14));
    painter.rect_stroke(
        rect,
        Rounding::same(999.0),
        Stroke::new(1.0_f32, color.gamma_multiply(0.32)),
    );
    painter.circle_filled(
        egui::pos2(rect.left() + pad_x + dot / 2.0, rect.center().y),
        dot / 2.0,
        color,
    );
    painter.galley(
        egui::pos2(
            rect.left() + pad_x + dot + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
}

/// Tombol untuk tindakan yang tidak bisa dibatalkan (keluar, hapus).
pub fn danger_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(text).strong().color(p.err))
            .fill(p.err.gamma_multiply(0.12))
            .stroke(Stroke::new(1.0_f32, p.err.gamma_multiply(0.45)))
            .rounding(Rounding::same(9.0))
            .min_size(egui::vec2(0.0, 34.0)),
    )
    .clicked()
}

/// Tombol utama (aksi yang paling sering dipakai).
pub fn primary_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(text).strong().color(Color32::WHITE))
            .fill(p.accent)
            .rounding(Rounding::same(9.0))
            .min_size(egui::vec2(0.0, 34.0)),
    )
    .clicked()
}

pub fn secondary_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(p.text))
            .fill(p.card_alt)
            .stroke(Stroke::new(1.0_f32, p.border))
            .rounding(Rounding::same(9.0))
            .min_size(egui::vec2(0.0, 34.0)),
    )
    .clicked()
}

/// Judul bagian di dalam kartu.
pub fn section(ui: &mut egui::Ui, p: &Palette, title: &str, hint: Option<&str>) {
    ui.label(egui::RichText::new(title).size(16.0).strong().color(p.text));
    if let Some(hint) = hint {
        ui.label(egui::RichText::new(hint).size(12.5).color(p.dim));
    }
    ui.add_space(6.0);
}

/// Baris keterangan kecil.
pub fn hint(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(egui::RichText::new(text).size(12.5).color(p.dim));
}
