#[derive(Debug, PartialEq)]
pub enum Navigation {
    Select(usize),
    Page { previous: bool, select_last: bool },
    Stay,
}

pub fn navigate(
    code: u32,
    count: usize,
    selected: usize,
    has_prev: bool,
    has_next: bool,
    composing: bool,
    modified: bool,
) -> Option<Navigation> {
    if modified {
        return None;
    }
    if count == 0 {
        return (composing && matches!(code, 37 | 39)).then_some(Navigation::Stay);
    }
    let selected = selected.min(count - 1);
    match code {
        37 if selected > 0 => Some(Navigation::Select(selected - 1)),
        39 if selected + 1 < count => Some(Navigation::Select(selected + 1)),
        37 | 38 if has_prev => Some(Navigation::Page {
            previous: true,
            select_last: code == 37,
        }),
        39 | 40 if has_next => Some(Navigation::Page {
            previous: false,
            select_last: false,
        }),
        37..=40 => Some(Navigation::Stay),
        _ => None,
    }
}

pub const PAGE: usize = 5;

pub fn slot_page(count: usize, page: usize, direction: i32) -> usize {
    page.saturating_add_signed(direction.signum() as isize)
        .min(count.saturating_sub(1) / PAGE)
}

pub fn prediction_index(code: u32, selected: usize, count: usize) -> Option<usize> {
    if count < 2 {
        return None;
    }
    match code {
        38 => Some((selected + count - 1) % count),
        40 => Some((selected + 1) % count),
        _ => None,
    }
}

// TSF offsets count UTF-16 code units, including both halves of supplementary characters.
pub fn patch_offsets(full: &str, start: usize, end: usize, expected: &str) -> Option<(i32, i32)> {
    let units: Vec<_> = full.encode_utf16().collect();
    if expected.is_empty()
        || !units
            .get(start..end)?
            .iter()
            .copied()
            .eq(expected.encode_utf16())
    {
        return None;
    }
    Some((
        i32::try_from(start).ok()?,
        i32::try_from(units.len() - end).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_slots_remain_reachable_and_partial_pages_are_bounded() {
        for len in 0..=127 {
            let mut page = slot_page(len, usize::MAX, 0);
            assert_eq!(page, len.saturating_sub(1) / PAGE);
            assert_eq!(slot_page(len, page, 1), page);
            while page > 0 {
                let previous = slot_page(len, page, -1);
                assert_eq!(slot_page(len, previous, 1), page);
                page = previous;
            }
            assert_eq!(slot_page(len, page, -1), 0);
        }
    }

    #[test]
    fn predictions_wrap_without_hijacking_horizontal_arrows() {
        assert_eq!(prediction_index(38, 0, 4), Some(3));
        assert_eq!(prediction_index(40, 3, 4), Some(0));
        assert_eq!(prediction_index(39, 0, 3), None);
        assert_eq!(prediction_index(40, 0, 0), None);
    }

    #[test]
    fn range_check_rejects_split_surrogates_and_mismatched_spans() {
        let sentence = "📧林言收";
        assert_eq!(patch_offsets(sentence, 3, 4, "言"), Some((3, 1)));
        assert_eq!(patch_offsets(sentence, 0, 2, "📧"), Some((0, 3)));
        assert_eq!(patch_offsets(sentence, 1, 2, "📧"), None);
        assert_eq!(patch_offsets(sentence, 3, 4, "妍"), None);
        assert_eq!(patch_offsets(sentence, 4, 9, "收"), None);
    }

    #[test]
    fn arrows_select_horizontally_and_page_vertically() {
        for composing in [false, true] {
            for count in 1..=5 {
                for selected in 0..count {
                    assert_eq!(
                        navigate(37, count, selected, false, false, composing, false),
                        Some(if selected > 0 {
                            Navigation::Select(selected - 1)
                        } else {
                            Navigation::Stay
                        })
                    );
                    assert_eq!(
                        navigate(39, count, selected, false, false, composing, false),
                        Some(if selected + 1 < count {
                            Navigation::Select(selected + 1)
                        } else {
                            Navigation::Stay
                        })
                    );
                    for code in [38, 40] {
                        assert_eq!(
                            navigate(code, count, selected, true, true, composing, false),
                            Some(Navigation::Page {
                                previous: code == 38,
                                select_last: false
                            })
                        );
                        assert_eq!(
                            navigate(code, count, selected, false, false, composing, false),
                            Some(Navigation::Stay)
                        );
                    }
                }
                assert_eq!(
                    navigate(37, count, 0, true, true, composing, false),
                    Some(Navigation::Page {
                        previous: true,
                        select_last: true
                    })
                );
                assert_eq!(
                    navigate(39, count, count - 1, true, true, composing, false),
                    Some(Navigation::Page {
                        previous: false,
                        select_last: false
                    })
                );
            }
        }
    }

    #[test]
    fn modifiers_and_empty_composition_do_not_move_the_preedit_cursor() {
        for code in 37..=40 {
            assert_eq!(navigate(code, 5, 2, true, true, true, true), None);
            assert_eq!(navigate(code, 0, 0, false, false, false, false), None);
        }
        for code in [37, 39] {
            assert_eq!(
                navigate(code, 0, 0, false, false, true, false),
                Some(Navigation::Stay)
            );
        }
        assert_eq!(navigate(13, 5, 0, true, true, true, false), None);
        assert_eq!(navigate(32, 5, 0, true, true, true, false), None);
    }
}
