//! Recognize short, complete plans. A partial match must never hide a caveat,
//! a citation, or the rest of a model response.
use super::{BODY, OverlayTheme, plain_text};
use rune::{El, TextStyle, col, row, text};
use rune_kit::{Kit, Markdown};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Now,
    Next,
    Risk,
    Number,
    Bullet,
}

struct Line<'a> {
    step: Step,
    label: &'a str,
    body: &'a str,
}

fn parse(markdown: &str) -> Option<Vec<Line<'_>>> {
    let mut lines: Vec<Line<'_>> = Vec::new();
    for raw in markdown.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if lines.len() == 4 {
            return None;
        }
        let previous = lines.last().map(|line| line.step);
        let (head, body) = raw.split_once(char::is_whitespace)?;
        let body = body.trim();
        if body.is_empty() {
            return None;
        }
        let (step, label, body) = if matches!(head, "-" | "*" | "•")
            && matches!(previous, None | Some(Step::Bullet))
            && !body.starts_with("**")
        {
            (Step::Bullet, "•", body)
        } else if matches!(previous, None | Some(Step::Number))
            && head.strip_suffix('.').and_then(|n| n.parse::<usize>().ok()) == Some(lines.len() + 1)
        {
            (Step::Number, head, body)
        } else {
            let raw = raw.strip_prefix("- ").unwrap_or(raw);
            let (head, body) = raw.split_once(char::is_whitespace)?;
            let without_colon = head.strip_suffix(':').unwrap_or(head);
            let label = if let Some(bold) = without_colon.strip_prefix("**") {
                let inner = bold.strip_suffix("**")?;
                inner.strip_suffix(':').unwrap_or(inner)
            } else {
                head.strip_suffix(':')?
            };
            let step = match (previous, label) {
                (None, "Now" | "Şimdi") => Step::Now,
                (Some(Step::Now), "Next" | "Sonra") => Step::Next,
                (Some(Step::Next), "Risk") => Step::Risk,
                _ => return None,
            };
            (step, label, body.trim())
        };
        lines.push(Line { step, label, body });
    }
    (lines.len() >= 2).then_some(lines)
}

/// Render the original Markdown for everything except an exact action plan or
/// a short list. Streaming, speech and history keep the original text.
pub(super) fn answer(markdown: &str, theme: &OverlayTheme, k: &Kit) -> El {
    match parse(markdown) {
        Some(lines) => render(lines, theme, k, false),
        None => Markdown::new(markdown.to_owned()).selectable(true).build(k),
    }
}

pub(super) fn compact(markdown: &str, theme: &OverlayTheme, k: &Kit) -> Option<El> {
    Some(render(parse(markdown)?, theme, k, true))
}

fn render(lines: Vec<Line<'_>>, theme: &OverlayTheme, k: &Kit, compact: bool) -> El {
    let count = lines.len();
    let rows = lines.into_iter().enumerate().map(|(i, line)| {
        let color = match line.step {
            Step::Now | Step::Number | Step::Bullet => theme.accent(),
            Step::Next => theme.text(),
            Step::Risk => theme.error(),
        };
        let badge = row()
            .w(if matches!(line.step, Step::Number | Step::Bullet) {
                23.0
            } else {
                52.0
            })
            .center()
            .py(2.0)
            .radius(5.0)
            .fill(color.alpha(0.13))
            .child(
                text(line.label.to_owned())
                    .font(TextStyle::new(11.5, 600.0))
                    .color(color),
            );
        let body = if compact {
            text(plain_text(line.body, 1))
                .w_full()
                .wrap_anywhere()
                .font(BODY)
                .color(theme.text())
                .max_lines(if count <= 2 || (i == 0 && count == 3) {
                    2
                } else {
                    1
                })
        } else {
            Markdown::new(line.body.to_owned())
                .selectable(true)
                .build(k)
        };
        row()
            .key(format!("step-{i}"))
            .w_full()
            .items_start()
            .gap(8.0)
            .child(badge)
            .child(col().grow(1.0).shrink().min_w(0.0).child(body))
    });
    col()
        .key("action-plan")
        .w_full()
        .gap(if compact { 4.0 } else { 7.0 })
        .children(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_localized_steps_and_keeps_inline_formatting() {
        let lines = parse(
            "**Şimdi** Nehirden çekil.\n\n**Sonra:** **Takımla** dön.\n- **Risk** Görüş yok.",
        )
        .unwrap();
        assert_eq!(lines[1].body, "**Takımla** dön.");
        assert_eq!(lines[2].step, Step::Risk);
        assert_eq!(parse("Now: Stay.\nNext: Retreat.").unwrap().len(), 2);
        assert_eq!(parse("1. Move\n2. Hold").unwrap()[1].step, Step::Number);
        assert_eq!(parse("- Left\n- Right").unwrap()[1].step, Step::Bullet);
    }

    #[test]
    fn keeps_free_text_partial_plans_and_citations_as_markdown() {
        for text in [
            "Now is a good time.\nNext time too.",
            "**Now** Wait.",
            "**Now** Go.\n**Next** Hide.\n[Source](https://example.org)",
            "**Şimdi** Bekle.\n**Risk**",
            "1. First\n3. Last",
            "1. First\n2. Second\n  - Extra details",
            "1. First\n2. Second\n3. Third\n4. Fourth\n5. Fifth",
        ] {
            assert!(parse(text).is_none());
        }
    }
}
