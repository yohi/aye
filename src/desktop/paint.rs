use super::dashboard::{Dashboard, Row};
use crate::notices::Severity;
use cairo::{Context, Format, ImageSurface};
use pangocairo::pango::{self, Alignment, EllipsizeMode, FontDescription, Layout};

type Color = (f64, f64, f64);
const PANEL: Color = (0.047, 0.086, 0.118);
const TEXT: Color = (0.90, 0.96, 0.97);
const MUTED: Color = (0.70, 0.80, 0.84);
const CYAN: Color = (0.36, 0.86, 0.90);
const WARN: Color = (1.0, 0.78, 0.43);
const CRITICAL: Color = (1.0, 0.54, 0.55);
const PAD: f64 = 16.0;

pub(super) fn render(
    dashboard: &Dashboard,
    width: i32,
    height: i32,
    scale: i32,
) -> Result<ImageSurface, cairo::Error> {
    let image = ImageSurface::create(Format::ARgb32, width * scale, height * scale)?;
    image.set_device_scale(f64::from(scale), f64::from(scale));
    let cr = Context::new(&image)?;
    let (width, height) = (f64::from(width), f64::from(height));
    let cut = (width / 4.0).min(height / 4.0).min(12.0);
    cr.move_to(cut, 2.0);
    cr.line_to(width - 2.0, 2.0);
    cr.line_to(width - 2.0, height - cut);
    cr.line_to(width - cut, height - 2.0);
    cr.line_to(2.0, height - 2.0);
    cr.line_to(2.0, cut);
    cr.close_path();
    rgba(&cr, PANEL, 0.86);
    cr.fill()?;
    let body_width = width - 2.0 * PAD;
    if body_width < 60.0 || height < 38.0 {
        return Ok(image);
    }
    let painter = Painter {
        layout: pangocairo::functions::create_layout(&cr),
        cr,
        width: body_width,
    };
    painter.layout.set_auto_dir(false);
    painter.layout.set_single_paragraph_mode(true);
    painter.layout.set_height(-1);
    painter.layout.set_ellipsize(EllipsizeMode::End);

    painter.text(
        "Aye",
        "Sans Bold 20px",
        (PAD, 8.0),
        body_width,
        TEXT,
        Alignment::Left,
    );
    let badge_color = if dashboard.freshness == "STALE" {
        WARN
    } else {
        CYAN
    };
    painter.text(
        dashboard.freshness,
        "Monospace Bold 11px",
        (PAD, 16.0),
        body_width,
        badge_color,
        Alignment::Right,
    );
    painter.text(
        "SYSTEM & AI MONITOR",
        "Monospace 10px",
        (PAD, 35.0),
        body_width,
        MUTED,
        Alignment::Left,
    );
    painter.rect(PAD, 53.0, body_width, 1.0, CYAN, 0.70)?;
    painter.text(
        &dashboard.alert_counts,
        "Monospace 11px",
        (PAD, 59.0),
        body_width,
        TEXT,
        Alignment::Left,
    );
    let mut y = 83.0;
    if let Some((severity, title)) = &dashboard.alert {
        let color = if *severity == Severity::Critical {
            CRITICAL
        } else {
            WARN
        };
        painter.rect(PAD, 80.0, 2.0, 17.0, color, 1.0)?;
        painter.text(
            title,
            "Sans Bold 12px",
            (PAD + 8.0, 79.0),
            body_width - 8.0,
            color,
            Alignment::Left,
        );
        y = 105.0;
    }

    let footer = height - 26.0;
    for section in &dashboard.sections {
        if y + 40.0 > footer {
            break;
        }
        painter.rect(PAD, y, body_width, 1.0, CYAN, 0.24)?;
        painter.text(
            section.title,
            "Monospace Bold 11px",
            (PAD, y + 5.0),
            body_width,
            CYAN,
            Alignment::Left,
        );
        y += 22.0;
        for row in &section.rows {
            let row_height = if row.detail {
                33.0
            } else if row.meter.is_some() || !row.history.is_empty() {
                23.0
            } else {
                17.0
            };
            if y + row_height > footer {
                break;
            }
            painter.row(row, y)?;
            y += row_height;
        }
        y += 8.0;
    }
    if footer >= 115.0 {
        painter.text(
            "¹ Includes reserved space  ·  Details: aye tui",
            "Sans 10px",
            (PAD, footer + 6.0),
            body_width,
            MUTED,
            Alignment::Left,
        );
    }
    Ok(image)
}

fn rgba(cr: &Context, color: Color, alpha: f64) {
    let (r, g, b) = color;
    cr.set_source_rgba(r, g, b, alpha);
}

struct Painter {
    cr: Context,
    layout: Layout,
    width: f64,
}

impl Painter {
    fn text(
        &self,
        value: &str,
        font: &str,
        origin: (f64, f64),
        width: f64,
        color: Color,
        alignment: Alignment,
    ) {
        self.layout
            .set_font_description(Some(&FontDescription::from_string(font)));
        self.layout
            .set_width((width * f64::from(pango::SCALE)) as i32);
        self.layout.set_alignment(alignment);
        self.layout.set_text(value);
        self.cr.move_to(origin.0, origin.1);
        rgba(&self.cr, color, 1.0);
        pangocairo::functions::show_layout(&self.cr, &self.layout);
    }

    fn rect(
        &self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        color: Color,
        alpha: f64,
    ) -> Result<(), cairo::Error> {
        self.cr.rectangle(x, y, w, h);
        rgba(&self.cr, color, alpha);
        self.cr.fill()
    }

    fn row(&self, row: &Row, y: f64) -> Result<(), cairo::Error> {
        let split = if row.detail || row.value.is_empty() {
            self.width
        } else {
            self.width * 0.42
        };
        self.text(
            &row.label,
            "Sans 12px",
            (PAD, y),
            split,
            MUTED,
            Alignment::Left,
        );
        let (x, value_y, value_width, align) = if row.detail {
            (PAD + 8.0, y + 15.0, self.width - 8.0, Alignment::Left)
        } else {
            let offset = self.width * 0.42 + 5.0;
            (PAD + offset, y, self.width - offset, Alignment::Right)
        };
        self.text(
            &row.value,
            "Monospace 11px",
            (x, value_y),
            value_width,
            TEXT,
            align,
        );
        if let Some(pct) = row.meter {
            self.rect(PAD, y + 16.0, self.width, 2.0, MUTED, 0.22)?;
            self.rect(
                PAD,
                y + 16.0,
                self.width * pct.clamp(0.0, 100.0) / 100.0,
                2.0,
                CYAN,
                0.92,
            )?;
        }
        if !row.history.is_empty() {
            let step = self.width / row.history.len() as f64;
            let peak = row.history.iter().flatten().copied().fold(0.0, f64::max);
            for (index, sample) in row.history.iter().enumerate() {
                if let Some(sample) = sample {
                    let height = if peak > 0.0 {
                        (5.0 * sample / peak).max(1.0)
                    } else {
                        1.0
                    };
                    self.rect(
                        PAD + step * index as f64,
                        y + 21.0 - height,
                        step - 2.0,
                        height,
                        CYAN,
                        0.67,
                    )?;
                }
            }
        }
        Ok(())
    }
}
