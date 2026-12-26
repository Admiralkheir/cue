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

/// Smaller models punctuate a label instead of making it bold.
const LABEL_MARKS: [char; 2] = [':', ','];

fn parse(markdown: &str) -> Option<Vec<Line<'_>>> {
    parse_lines(markdown).or_else(|| parse_paragraph(markdown.trim()))
}

/// The same steps written as sentences of one paragraph. Every sentence stays in a step.
fn parse_paragraph(text: &str) -> Option<Vec<Line<'_>>> {
    if text.contains('\n') {
        return None;
    }
    let [now, next, risk] = [["Now", "Next", "Risk"], ["Şimdi", "Sonra", "Risk"]]
        .into_iter()
        .find(|[now, ..]| after_label(text, now).is_some())?;
    let (now_body, rest) = split_at_label(after_label(text, now)?, next)?;
    let (next_body, risk_body) = match split_at_label(rest, risk) {
        Some((body, rest)) => (body, Some(rest)),
        None => (rest, None),
    };
    let lines: Vec<_> = [
        (Step::Now, now, Some(now_body)),
        (Step::Next, next, Some(next_body)),
        (Step::Risk, risk, risk_body),
    ]
    .into_iter()
    .filter_map(|(step, label, body)| body.map(|body| Line { step, label, body }))
    .collect();
    lines
        .iter()
        .all(|line| !line.body.is_empty())
        .then_some(lines)
}

/// What follows `label` at the start of `text`, if it's bold or has a mark after it.
/// "Now is a good time" is a sentence, not a step.
fn after_label<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let rest = match text.strip_prefix("**") {
        Some(bold) => {
            let rest = bold.strip_prefix(label)?;
            let rest = rest.strip_prefix(LABEL_MARKS).unwrap_or(rest);
            let rest = rest.strip_prefix("**")?;
            rest.strip_prefix(LABEL_MARKS).unwrap_or(rest)
        }
        None => text.strip_prefix(label)?.strip_prefix(LABEL_MARKS)?,
    };
    Some(rest.trim())
}

/// Splits `text` at the first sentence that starts with `label`.
fn split_at_label<'a>(text: &'a str, label: &str) -> Option<(&'a str, &'a str)> {
    text.match_indices(['.', '!', '?', '…'])
        .find_map(|(index, end)| {
            let (before, after) = text.split_at(index + end.len());
            after.starts_with(char::is_whitespace).then_some(())?;
            Some((before.trim(), after_label(after.trim_start(), label)?))
        })
}

fn parse_lines(markdown: &str) -> Option<Vec<Line<'_>>> {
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
            let unmarked = head.strip_suffix(LABEL_MARKS).unwrap_or(head);
            let label = if let Some(bold) = unmarked.strip_prefix("**") {
                let inner = bold.strip_suffix("**")?;
                inner.strip_suffix(LABEL_MARKS).unwrap_or(inner)
            } else {
                head.strip_suffix(LABEL_MARKS)?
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
    fn recognizes_plans_from_models_that_skip_the_bold_labels() {
        let lines = parse("Şimdi, iksir iç.  \nSonra, kapıya dön.  \nRisk: Golem güçlü.").unwrap();
        assert_eq!(lines[1].body, "kapıya dön.");
        assert_eq!(lines[2].step, Step::Risk);

        let lines = parse(
            "Şimdi, iksir iç. Çünkü HP 18, savaşmak için çok düşük. Sonra, gümüş anahtarı bul. \
             Risk: Golem canını düşürür.",
        )
        .unwrap();
        assert_eq!(
            lines[0].body,
            "iksir iç. Çünkü HP 18, savaşmak için çok düşük."
        );
        assert_eq!(lines[1].body, "gümüş anahtarı bul.");
        assert_eq!(lines[2].body, "Golem canını düşürür.");
        assert_eq!(
            parse("**Now** Wait 2.5 seconds. **Next:** Go!")
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn keeps_free_text_partial_plans_and_citations_as_markdown() {
        for text in [
            "Now is a good time. Next time too.",
            "Now, wait here.",
            "Şimdi, iksir iç. sonra kapıya dön.",
            "Now, wait. Next,",
            "Now, wait. Next, go.\n\nThat's only a guess.",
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
