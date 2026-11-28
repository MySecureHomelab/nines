//! Petits graphiques SVG rendus côté serveur (aucune donnée utilisateur dedans, que des nombres et dates).
use std::fmt::Write;

use chrono::{DateTime, NaiveDate, Utc};

pub fn pct(up: i64, total: i64) -> Option<f64> {
    (total > 0).then(|| up as f64 * 100.0 / total as f64)
}

/// Arrondi vers le bas : 99.999 % ne s'affiche jamais "100.00%".
pub fn fmt_pct(p: Option<f64>) -> String {
    match p {
        None => "—".into(),
        Some(p) if p >= 100.0 => "100%".into(),
        Some(p) => format!("{:.2}%", (p * 100.0).floor() / 100.0),
    }
}

pub fn tone(p: Option<f64>) -> &'static str {
    match p {
        None => "none",
        Some(p) if p >= 99.9 => "up",
        Some(p) if p >= 95.0 => "warn",
        _ => "down",
    }
}

/// Hauteurs (rouge, orange) d'une barre de `h` : proportionnelles, mais visibles dès le premier check.
fn segments(down: i64, degraded: i64, total: i64, h: f64) -> (f64, f64) {
    let part = |n: i64| if n <= 0 { 0.0 } else { (h * n as f64 / total as f64).max(3.0) };
    let red = part(down).min(h);
    let orange = part(degraded).min(h - red);
    (red, orange)
}

/// Une barre par jour : verte, avec en haut une part rouge (panne) et orange (dégradé)
/// proportionnelle. Chaque barre porte ses chiffres en data-* pour la sélection de période (app.js).
pub fn uptime_bars(days: &[(NaiveDate, Option<crate::pages::DayStat>)]) -> String {
    const H: f64 = 32.0;
    let n = days.len();
    let today = Utc::now();
    let mut s = format!(
        r#"<svg class="bars" viewBox="0 0 {} 32" preserveAspectRatio="none" role="img" aria-label="Daily uptime over the last {n} days" data-bars>"#,
        n * 6 - 2
    );
    for (i, (day, st)) in days.iter().enumerate() {
        let x = i * 6;
        let date = day.format("%Y-%m-%d");
        let human = day.format("%b %-d, %Y");
        let Some(st) = st else {
            let _ = write!(s, r#"<g data-day="{date}"><rect class="b-none" x="{x}" y="0" width="4" height="32" rx="1"/><title>{human} · no data</title></g>"#);
            continue;
        };
        let down = st.total - st.up;
        // Minutes couvertes : la journée entière, ou ce qui s'est écoulé aujourd'hui.
        let minutes = if *day == today.date_naive() { (today - day.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc()).num_minutes().max(1) } else { 1440 };
        let est = |n: i64| (n as f64 / st.total as f64 * minutes as f64).round() as i64;
        let (red, orange) = segments(down, st.degraded, st.total, H);
        let mut label = format!("{human} · {}", fmt_pct(pct(st.up, st.total)));
        if down > 0 {
            let _ = write!(label, " · ~{} min down", est(down));
        }
        if st.degraded > 0 {
            let _ = write!(label, " · ~{} min degraded", est(st.degraded));
        }
        let _ = write!(
            s,
            r#"<g data-day="{date}" data-up="{}" data-degraded="{}" data-total="{}" data-minutes="{minutes}"><rect class="b-up" x="{x}" y="0" width="4" height="32" rx="1"/>"#,
            st.up, st.degraded, st.total
        );
        if red > 0.0 {
            let _ = write!(s, r#"<rect class="b-down" x="{x}" y="0" width="4" height="{red:.2}" rx="1"/>"#);
        }
        if orange > 0.0 {
            let _ = write!(s, r#"<rect class="b-warn" x="{x}" y="{red:.2}" width="4" height="{orange:.2}" rx="1"/>"#);
        }
        let _ = write!(s, "<title>{label}</title></g>");
    }
    s.push_str("</svg>");
    s
}

/// Ligne de latence compacte ; les checks en échec sont marqués en rouge.
pub fn sparkline(points: &[(Option<u32>, bool)]) -> String {
    const W: f64 = 120.0;
    const H: f64 = 28.0;
    if points.is_empty() {
        return String::new();
    }
    let max = points.iter().filter_map(|p| p.0).max().unwrap_or(1).max(1) as f64;
    let step = if points.len() > 1 {
        W / (points.len() - 1) as f64
    } else {
        0.0
    };
    let (mut line, mut marks) = (String::new(), String::new());
    for (i, (lat, up)) in points.iter().enumerate() {
        let x = i as f64 * step;
        if let Some(l) = lat {
            let y = H - 3.0 - (*l as f64 / max) * (H - 6.0);
            let _ = write!(
                line,
                "{}{x:.1},{y:.1} ",
                if line.is_empty() { "M" } else { "L" }
            );
        }
        if !up {
            let _ = write!(
                marks,
                r#"<rect class="s-down" x="{:.1}" y="0" width="2" height="{H}"/>"#,
                x - 1.0
            );
        }
    }
    format!(
        r#"<svg class="spark" viewBox="0 0 {W} {H}" preserveAspectRatio="none" aria-hidden="true">{marks}<path d="{line}"/></svg>"#
    )
}

/// Jauge à graduations, échelle 90 → 100 % (en dessous de 90 % tout est éteint).
pub fn gauge(p: Option<f64>) -> String {
    const N: usize = 61;
    let lit = p.map_or(0, |p| {
        (((p - 90.0) / 10.0).clamp(0.0, 1.0) * (N - 1) as f64).round() as usize + 1
    });
    let cls = tone(p);
    let mut s = String::from(r#"<svg class="gauge" viewBox="0 0 200 200" aria-hidden="true">"#);
    for i in 0..N {
        let a = (135.0 + 270.0 * i as f64 / (N - 1) as f64).to_radians();
        let (c, si) = (a.cos(), a.sin());
        let r1 = if i % 5 == 0 { 70.0 } else { 77.0 };
        let _ = write!(
            s,
            r#"<line class="{}" x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}"/>"#,
            if i < lit { cls } else { "off" },
            100.0 + c * r1,
            100.0 + si * r1,
            100.0 + c * 88.0,
            100.0 + si * 88.0
        );
    }
    s.push_str("</svg>");
    s
}

fn nice_max(v: u32) -> u32 {
    let v = v.max(10);
    let mag = 10u32.pow(v.ilog10());
    [1, 2, 5, 10]
        .iter()
        .map(|m| m * mag)
        .find(|m| *m >= v)
        .unwrap_or(10 * mag)
}

/// Latence sur une fenêtre de temps : courbe + aire, échecs en bas, axes discrets.
pub fn latency_chart(
    points: &[(DateTime<Utc>, Option<u32>, bool)],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> String {
    const W: f64 = 800.0;
    const PLOT_H: f64 = 150.0;
    const H: f64 = 182.0;
    let span = (to - from).num_milliseconds().max(1) as f64;
    let max = nice_max(points.iter().filter_map(|p| p.1).max().unwrap_or(0));
    let x = |t: DateTime<Utc>| ((t - from).num_milliseconds() as f64 / span * W).clamp(0.0, W);
    let y = |l: u32| 4.0 + (1.0 - l as f64 / max as f64) * (PLOT_H - 4.0);

    let mut s = format!(
        r#"<svg class="chart" viewBox="0 0 {W} {H}" preserveAspectRatio="none" role="img" aria-label="Response time">"#
    );
    for frac in [0.0, 0.5, 1.0] {
        let gy = 4.0 + frac * (PLOT_H - 4.0);
        let _ = write!(
            s,
            r#"<line class="grid" x1="0" y1="{gy:.1}" x2="{W}" y2="{gy:.1}"/><text class="axis" x="2" y="{:.1}">{} ms</text>"#,
            gy - 4.0,
            ((1.0 - frac) * max as f64).round()
        );
    }

    // Segments continus (un check en erreur sans latence coupe la courbe).
    let mut segments: Vec<Vec<(f64, f64)>> = vec![Vec::new()];
    for (t, lat, up) in points {
        match lat {
            Some(l) => segments.last_mut().unwrap().push((x(*t), y(*l))),
            None => segments.push(Vec::new()),
        }
        if !up {
            let _ = write!(
                s,
                r#"<rect class="fail" x="{:.1}" y="{}" width="2" height="6"/>"#,
                x(*t) - 1.0,
                PLOT_H + 4.0
            );
        }
    }
    for seg in segments.iter().filter(|s| !s.is_empty()) {
        let pts: Vec<String> = seg.iter().map(|(x, y)| format!("{x:.1},{y:.1}")).collect();
        let _ = write!(
            s,
            r#"<path class="area" d="M{:.1},{PLOT_H} L{} L{:.1},{PLOT_H} Z"/><path class="line" d="M{}"/>"#,
            seg[0].0,
            pts.join(" L"),
            seg[seg.len() - 1].0,
            pts.join(" L")
        );
    }

    for i in 0..=4 {
        let t = from + (to - from) * i / 4;
        let anchor = match i {
            0 => "start",
            4 => "end",
            _ => "middle",
        };
        let _ = write!(
            s,
            r#"<text class="axis" x="{:.1}" y="{}" text-anchor="{anchor}">{}</text>"#,
            W * i as f64 / 4.0,
            H - 2.0,
            t.format("%H:%M")
        );
    }
    s.push_str("</svg>");
    s
}

/// Un point par check, du plus ancien au plus récent.
pub fn dots(ups: &[bool]) -> String {
    let mut s = format!(
        r#"<svg class="dots" viewBox="0 0 {} 8" role="img" aria-label="Last {} checks">"#,
        (ups.len() * 8).max(8),
        ups.len()
    );
    for (i, up) in ups.iter().enumerate() {
        let _ = write!(
            s,
            r#"<circle class="{}" cx="{}" cy="4" r="3"/>"#,
            if *up { "d-up" } else { "d-down" },
            i * 8 + 4
        );
    }
    s.push_str("</svg>");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pct_formatting_never_rounds_up_to_100() {
        assert_eq!(fmt_pct(Some(99.999)), "99.99%");
        assert_eq!(fmt_pct(Some(100.0)), "100%");
        assert_eq!(fmt_pct(None), "—");
        assert_eq!(pct(0, 0), None);
        assert_eq!(tone(Some(99.95)), "up");
        assert_eq!(tone(Some(97.0)), "warn");
        assert_eq!(tone(Some(50.0)), "down");
    }

    #[test]
    fn nice_max_rounds_to_readable_axis() {
        assert_eq!(nice_max(0), 10);
        assert_eq!(nice_max(340), 500);
        assert_eq!(nice_max(1200), 2000);
        assert_eq!(nice_max(1000), 1000);
    }
}

#[cfg(test)]
mod bar_tests {
    use super::segments;

    #[test]
    fn segments_are_proportional_and_visible() {
        assert_eq!(segments(0, 0, 100, 32.0), (0.0, 0.0));
        assert_eq!(segments(50, 25, 100, 32.0), (16.0, 8.0));
        assert_eq!(segments(1, 1, 1440, 32.0), (3.0, 3.0), "a single bad check stays visible");
        assert_eq!(segments(100, 0, 100, 32.0), (32.0, 0.0));
        let (r, o) = segments(90, 10, 100, 32.0);
        assert!(r + o <= 32.0);
    }
}
