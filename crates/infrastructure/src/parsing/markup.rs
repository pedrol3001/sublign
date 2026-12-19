/// Keeps `<i>`, `<b>` and `<u>`, and drops every other tag.
///
/// Those three work in every player. Others, such as `<font>`, are often shown
/// as text on a television. A `<` that does not start a tag stays.
pub(super) fn keep_basic_tags(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        result.push_str(&rest[..open]);
        rest = &rest[open..];
        let starts_tag = rest[1..].starts_with(|c: char| c == '/' || c.is_ascii_alphabetic());
        let Some(close) = rest.find('>').filter(|_| starts_tag) else {
            result.push('<');
            rest = &rest[1..];
            continue;
        };
        let tag = rest[..=close].to_ascii_lowercase();
        if matches!(
            tag.as_str(),
            "<i>" | "</i>" | "<b>" | "</b>" | "<u>" | "</u>"
        ) {
            result.push_str(&tag);
        }
        rest = &rest[close + 1..];
    }
    result.push_str(rest);
    result
}

/// Drops `{\an8}` and similar ASS codes that people put in SRT files.
pub(super) fn drop_ass_codes(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{\\") {
        result.push_str(&rest[..open]);
        rest = rest[open..]
            .find('}')
            .map_or("", |close| &rest[open + close + 1..]);
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_basic_tags_survive() {
        let text = "<font color=\"#fff\"><I>I <3 you</I></font> 1 < 2 <c.red>x</c>";
        assert_eq!(keep_basic_tags(text), "<i>I <3 you</i> 1 < 2 x");
    }

    #[test]
    fn ass_codes_are_dropped() {
        assert_eq!(drop_ass_codes("{\\an8}Up {here}"), "Up {here}");
        assert_eq!(drop_ass_codes("a{\\broken"), "a");
    }
}
