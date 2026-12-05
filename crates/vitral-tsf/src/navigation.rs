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

#[cfg(test)]
mod tests {
    use super::*;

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
