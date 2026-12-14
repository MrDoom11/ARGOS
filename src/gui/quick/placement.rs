//! Placement uses physical screen coordinates, including negative monitor origins.
use super::*;

#[derive(Default)]
pub(super) struct Placement {
    // Automatic anchor reserves both columns, so the navigation stays put.
    pub automatic: POINT,
    // A user's deliberate move overrides automatic placement for this session.
    pub manual: Option<POINT>,
    pub grab: Option<POINT>,
}

fn origin(work: RECT, p: POINT, w: i32, h: i32) -> POINT {
    POINT {
        x: p.x.min(work.right - w).max(work.left),
        y: p.y.min(work.bottom - h).max(work.top),
    }
}

fn overlap(a: RECT, b: RECT) -> i64 {
    let x = (a.right.min(b.right) - a.left.max(b.left)).max(0);
    let y = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    i64::from(x) * i64::from(y)
}

fn choose(work: RECT, grid: RECT, click: POINT, dpi: i32) -> POINT {
    let w = px(LEFT + RIGHT, dpi);
    let h = px(HEIGHT, dpi);
    let pad = px(8, dpi);
    let x = click.x - w / 2;
    let y = click.y - px(60, dpi);
    // The opposite corners are useful when the dashboard is maximized. In
    // that case try to leave at least the clicked part of the board visible.
    let candidates = [
        (grid.right + pad, y),
        (grid.left - w - pad, y),
        (x, grid.bottom + pad),
        (x, grid.top - h - pad),
        (work.left, work.top),
        (work.right - w, work.top),
        (work.left, work.bottom - h),
        (work.right - w, work.bottom - h),
    ];
    let focus = area(
        click.x - px(90, dpi),
        click.y - px(45, dpi),
        click.x + px(90, dpi),
        click.y + px(45, dpi),
    );
    candidates
        .into_iter()
        .map(|(x, y)| origin(work, POINT { x, y }, w, h))
        .min_by_key(|p| {
            let menu = area(p.x, p.y, p.x + w, p.y + h);
            let dx = i64::from(click.x - click.x.clamp(menu.left, menu.right));
            let dy = i64::from(click.y - click.y.clamp(menu.top, menu.bottom));
            let covered = overlap(menu, grid);
            (
                covered,
                if covered == 0 {
                    0
                } else {
                    overlap(menu, focus)
                },
                dx * dx + dy * dy,
            )
        })
        .unwrap_or_default()
}

pub(super) fn fitted_dpi(work: RECT, dpi: i32) -> i32 {
    dpi.min(width(work) * 96 / (LEFT + RIGHT))
        .min(height(work) * 96 / HEIGHT)
}
impl Placement {
    pub fn new(owner: HWND, work: RECT, point: POINT, dpi: i32, manual: Option<POINT>) -> Self {
        let mut grid = RECT::default();
        unsafe {
            GetWindowRect(owner, &mut grid);
        }
        let automatic = choose(work, grid, point, dpi);
        let manual =
            manual.filter(|&pt| !unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONULL) }.is_null());
        Self {
            automatic,
            manual,
            grab: None,
        }
    }
    pub fn title(p: &Popup, pt: POINT) -> bool {
        let logical = POINT {
            x: pt.x * 96 / p.dpi,
            y: pt.y * 96 / p.dpi,
        };
        (0..model::TOP).contains(&logical.y)
            && (0..p.width).contains(&logical.x)
            && p.hit(logical).is_none()
            && (logical.x < 151 || logical.x >= LEFT)
            && logical.y < 51
    }
}

pub(super) fn position(hwnd: HWND, popup: &RefCell<Popup>) {
    let (pt, w, h) = {
        let p = popup.borrow();
        let pt = p.placement.manual.unwrap_or(p.placement.automatic);
        let work = work_area(pt);
        let w = px(p.width, p.dpi);
        let h = px(HEIGHT, p.dpi);
        (origin(work, pt, w, h), w, h)
    };
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            pt.x,
            pt.y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

// Never hold a RefCell borrow during SetWindowPos, which dispatches window messages.
pub(super) fn drag(hwnd: HWND, cell: &RefCell<Popup>, msg: u32, lp: LPARAM) -> bool {
    let mut cursor = message_point(lp);
    if msg == WM_LBUTTONDOWN && Placement::title(&cell.borrow(), cursor) {
        let mut p = cell.borrow_mut();
        p.placement.grab = Some(cursor);
        p.hover = None;
        p.pressed = None;
        invalidate(hwnd);
        return true;
    }
    let Some(offset) = cell.borrow().placement.grab else {
        return false;
    };
    if unsafe { ClientToScreen(hwnd, &mut cursor) } == 0 {
        return true;
    }
    let pt = POINT {
        x: cursor.x - offset.x,
        y: cursor.y - offset.y,
    };
    let finish = msg == WM_LBUTTONUP;
    let work = work_area(cursor);
    let target = {
        let mut p = cell.borrow_mut();
        let target = origin(work, pt, px(p.width, p.dpi), px(HEIGHT, p.dpi));
        p.placement.manual = Some(target);
        if finish {
            p.placement.grab = None;
        }
        target
    };
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            target.x,
            target.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    if finish {
        rescale(hwnd, cell, work);
    }
    true
}

pub(super) fn rescale(hwnd: HWND, cell: &RefCell<Popup>, work: RECT) {
    let dpi = fitted_dpi(work, unsafe { GetDpiForWindow(hwnd) } as i32);
    if dpi < 60 || cell.borrow().dpi == dpi {
        return;
    }
    let fonts = draw::Fonts::new(dpi);
    let edit = unsafe { GetWindow(hwnd, GW_CHILD) };
    unsafe {
        SendMessageW(edit, WM_SETFONT, fonts.normal as usize, 0);
        SetWindowPos(
            edit,
            null_mut(),
            px(47, dpi),
            px(62, dpi),
            px(139, dpi),
            px(21, dpi),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    {
        let mut p = cell.borrow_mut();
        p.dpi = dpi;
        p.fonts = fonts;
    }
    position(hwnd, cell);
    invalidate(hwnd);
    invalidate(edit);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_both_columns_clear_of_the_grid_on_each_side() {
        for (work, board, click, dpi) in [
            (
                area(2560, 0, 4480, 1040),
                area(2560, 0, 4480, 277),
                POINT { x: 4200, y: 32 },
                96,
            ),
            (
                area(-1920, -100, 0, 940),
                area(-1920, 650, 0, 940),
                POINT { x: -1820, y: 735 },
                120,
            ),
            (
                area(0, 0, 1920, 1040),
                area(0, 0, 900, 1040),
                POINT { x: 22, y: 993 },
                144,
            ),
            (
                area(0, 0, 1920, 1040),
                area(900, 0, 1920, 1040),
                POINT { x: 1880, y: 11 },
                96,
            ),
        ] {
            let p = choose(work, board, click, dpi);
            let menu = area(p.x, p.y, p.x + px(LEFT + RIGHT, dpi), p.y + px(HEIGHT, dpi));
            assert_eq!(overlap(board, menu), 0);
            assert_eq!(overlap(work, menu), overlap(menu, menu));
        }
    }

    #[test]
    fn maximized_panel_leaves_the_clicked_corner_visible() {
        let work = area(-1920, 0, 0, 1040);
        let p = choose(work, work, POINT { x: -45, y: 51 }, 96);
        assert_eq!(
            overlap(
                area(p.x, p.y, p.x + LEFT + RIGHT, p.y + HEIGHT),
                area(-160, 0, 0, 120)
            ),
            0
        );
    }
}
