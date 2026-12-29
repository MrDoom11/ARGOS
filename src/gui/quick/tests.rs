use super::*;

fn sample() -> Window {
    let mut board = Board::new([CPU_USAGE_INDEX, FRAME_SENSOR_START, RAM_USED_INDEX]);
    board.columns = 6;
    board.rows = 4;
    board.refresh_ms = 200;
    board.set_alias(CPU_USAGE_INDEX, "Núcleo & carga");
    let monitor = Monitor::idle(Vec::new(), 200, board.cpu_metrics());
    let mut app = Window::new(monitor, board, 96, Source::PortableExact);
    let mut snapshot = dropdown_mode::native_tests::test_snapshot();
    snapshot.metrics[CPU_USAGE_INDEX].name = "Uso da CPU";
    snapshot.metrics[RAM_USED_INDEX].name = "Memória em uso";
    snapshot.metrics[FRAME_SENSOR_START].name = "FPS do aplicativo";
    app.update_snapshot(Some(Arc::new(snapshot)));
    app
}

#[test]
fn apps_category_includes_exactly_six_independent_sensors() {
    let mut app = sample();
    let model = Model::new(Page::Sensors, 8);
    let layout = model.build(&app, null_mut());
    let ids = layout
        .items
        .iter()
        .filter_map(|item| match item.action {
            Action::Add(id) => Some(id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, crate::watch::APP_INDICES.collect::<Vec<_>>());
    let mut search = Model::new(Page::Search, 0);
    search.filter = "apps".to_owned();
    let results = search.build(&app, null_mut());
    assert!(ids.iter().all(|&id| {
        results
            .items
            .iter()
            .any(|item| item.action == Action::Add(id))
    }));
    for id in ids {
        assert!(app.apply_selection(SENSOR_FIRST + id, None));
        assert!(app.board.contains(id));
    }
    assert!(app.apply_selection(SENSOR_FIRST + crate::watch::APP_START, None));
    for id in crate::watch::APP_INDICES {
        assert_eq!(app.board.contains(id), id != crate::watch::APP_START);
    }
}

#[test]
fn presets_preview_and_cancel_without_touching_the_board() {
    let state = RefCell::new(sample());
    let original = state.borrow().board.clone();
    let mut model = Model::new(Page::Grid, 0);
    let build = |model: &Model| model.build(&state.borrow(), null_mut());
    let nav = Action::Go(Page::Presets);
    assert!(build(&model).items.iter().any(|item| item.action == nav));
    model.execute(null_mut(), &state, nav);
    assert_eq!(build(&model).limit(), 0);
    for (i, preset) in PRESETS.iter().enumerate() {
        let cmd = PRESET_FIRST + i;
        let layout = build(&model);
        let entry = layout
            .items
            .iter()
            .find(|it| it.text == preset.name)
            .unwrap();
        assert_eq!(entry.action, Action::Confirm(cmd));
        model.execute(null_mut(), &state, entry.action);
        assert_eq!(model.page, Page::Confirm(cmd));
        let preview = build(&model);
        assert_eq!(preview.limit(), 0);
        let heading = preview
            .items
            .iter()
            .find(|it| it.text == preset.name)
            .unwrap();
        if preset.is_developer() {
            assert_eq!(heading.hint, "6 × 4");
            assert!(preview.items.iter().any(|it| it.text.contains("células")));
        } else {
            assert!(heading.hint.ends_with(" × 2"));
        }
        assert!(preview.items.iter().any(|it| it.action == Action::Cmd(cmd)));
        model.execute(null_mut(), &state, Action::Back);
        assert_eq!(model.page, Page::Presets);
    }
    model.back();
    assert_eq!(model.page, Page::Grid);
    assert_eq!(state.borrow().board, original);
    assert!(!state.borrow().history.available(UNDO));
    model.navigate(Page::Search);
    model.filter = "streaming".to_owned();
    assert!(
        build(&model)
            .items
            .iter()
            .any(|it| matches!(it.action, Action::Confirm(_)))
    );
}

#[test]
fn normal_window_pin_is_visible_and_searchable() {
    let mut app = sample();
    let model = Model::new(Page::Window, 0);
    for selected in [false, true] {
        let layout = model.build(&app, null_mut());
        let pin = layout
            .items
            .iter()
            .find(|it| it.action == Action::Cmd(ALWAYS_ON_TOP))
            .unwrap();
        assert_eq!(pin.selected, selected);
        assert_eq!(pin.text, "Sempre no topo");
        assert!(pin.rect.bottom <= BOTTOM);
        assert!(
            !layout
                .items
                .iter()
                .any(|it| it.action == Action::Cmd(DROPDOWN_PIN))
        );
        assert!(app.apply_selection(ALWAYS_ON_TOP, None));
    }
    let mut search = Model::new(Page::Search, 0);
    search.filter = "sempre topo".to_owned();
    assert!(
        search
            .build(&app, null_mut())
            .items
            .iter()
            .any(|it| it.action == Action::Go(Page::Window))
    );
}

#[test]
fn grid_and_position_commands_cover_the_last_slot_without_overlap() {
    let mut app = sample();
    let mut model = Model::new(Page::Grid, 0);
    let layout = model.build(&app, null_mut());
    assert_eq!(
        layout
            .items
            .iter()
            .filter(|i| matches!(i.action, Action::Grid(..)))
            .count(),
        100
    );
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.action == Action::Grid(10, 10) && i.rect.bottom <= BOTTOM)
    );
    app.board.columns = 10;
    app.board.rows = 10;
    model.navigate(Page::Move);
    let layout = model.build(&app, null_mut());
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.action == Action::Cmd(MOVE_PANEL_FIRST + 99) && i.text == "100")
    );
    assert!(app.apply_selection(MOVE_PANEL_FIRST + 99, Some(0)));
    assert_eq!(app.board.panels[99], [CPU_USAGE_INDEX]);
    assert!(!app.apply_selection(RENAME_FIRST, Some(99)));
    assert_eq!(app.board.panels.len(), 100);
}

#[test]
fn occupied_destination_cannot_turn_move_into_deactivation() {
    let state = RefCell::new(sample());
    for page in [Page::Sensors, Page::Search] {
        let mut model = Model::new(page, 0);
        model.target = Some(99);
        assert!(!model.cancel_filled_target(&state.borrow()));
        assert_eq!(model.target, Some(99));

        // An edit such as Undo has restored a sensor to the requested slot.
        assert!(state.borrow_mut().board.move_panel(0, 99));
        let before = state.borrow().board.clone();
        model.execute(null_mut(), &state, Action::Add(FRAME_SENSOR_START));
        assert_eq!(model.page, Page::Root);
        assert_eq!(model.target, None);
        assert_eq!(state.borrow().board, before);
        assert!(!state.borrow().history.available(UNDO));
        assert!(state.borrow_mut().board.move_panel(99, 0));
    }
}

#[test]
fn find_original_and_custom_name_and_edit_an_individual_list_item() {
    let mut app = sample();
    let mut model = Model::new(Page::Search, 0);
    for query in ["nucleo", "uso da cpu"] {
        model.filter = query.into();
        let layout = model.build(&app, null_mut());
        assert!(
            layout
                .items
                .iter()
                .any(|i| i.action == Action::Rename(CPU_USAGE_INDEX))
        );
        assert!(
            layout
                .items
                .iter()
                .any(|i| i.action == Action::Add(CPU_USAGE_INDEX) && i.selected)
        );
    }
    assert!(app.board.group(2, 0));
    model.sensor = Some(CPU_USAGE_INDEX);
    model.navigate(Page::Cell);
    let layout = model.build(&app, null_mut());
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.action == Action::Rename(RAM_USED_INDEX))
    );
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.action == Action::Rename(CPU_USAGE_INDEX))
    );
}

fn view(app: &Window, model: &Model) -> RefCell<Popup> {
    RefCell::new(Popup {
        placement: Placement::default(),
        layout: model.build(app, null_mut()),
        theme: Theme::Dark,
        fonts: draw::Fonts::new(96),
        buffer: BackBuffer::default(),
        dpi: 96,
        width: LEFT + RIGHT,
        scroll: 0,
        hover: None,
        pressed: None,
        pending: None,
        closed: false,
        paused: false,
    })
}

#[test]
fn open_updates_page_refreshes_once_per_transition_without_input() {
    let state = RefCell::new(sample());
    let mut model = Model::new(Page::Settings, 0);
    model.navigate(Page::Updates);
    let cell = view(&state.borrow(), &model);
    let (window, _) = popup(null_mut(), &cell).unwrap();
    let mut refresh = || {
        let action = cell.borrow_mut().next_action(model.page, &state);
        assert_eq!(action, Some(Action::None));
        model.execute(null_mut(), &state, action.unwrap());
        assert_eq!(model.page, Page::Updates);
        let mut popup = cell.borrow_mut();
        popup.layout = model.build(&state.borrow(), null_mut());
        assert!(popup.next_action(model.page, &state).is_none());
        assert!(!popup.closed && unsafe { IsWindow(window.0) } != 0);
    };
    let text = |label: &str| cell.borrow().layout.items.iter().any(|i| i.text == label);
    let command = |cmd| {
        cell.borrow()
            .layout
            .items
            .iter()
            .any(|i| i.action == Action::Cmd(cmd))
    };
    for outcome in [
        Ok(None),
        Err("offline".into()),
        Ok(Some(semver::Version::new(1, 2, 3))),
    ] {
        let ready = matches!(outcome, Ok(Some(_)));
        let failed = outcome.is_err();
        state
            .borrow_mut()
            .updater
            .complete_check_for_test(true, outcome);
        refresh();
        assert!(text("Buscando por atualizações…"));
        assert!(!command(UPDATE_CHECK));
        state.borrow_mut().poll_updates(Instant::now(), true);
        refresh();
        assert!(!text("Buscando por atualizações…"));
        assert_eq!(command(UPDATE_CHECK), !ready);
        assert_eq!(text("O ARGOS está atualizado"), !failed && !ready);
        assert_eq!(command(UPDATE_CHECK_DETAILS), failed);
        assert_eq!(text("ARGOS 1.2.3 disponível"), ready);
        assert_eq!(command(UPDATE_RESTART), ready);
        assert_eq!(command(UPDATE_SCHEDULE), ready);
    }
}

#[test]
fn background_update_waits_for_the_panel_and_leaves_other_pages_alone() {
    let state = RefCell::new(sample());
    let settings = Model::new(Page::Settings, 0);
    let cell = view(&state.borrow(), &settings);
    let sensors = view(&state.borrow(), &Model::new(Page::Sensors, 0));
    let now = Instant::now();
    let version = semver::Version::new(1, 2, 3);
    state
        .borrow_mut()
        .updater
        .complete_check_for_test(false, Ok(Some(version)));
    state.borrow_mut().poll_updates(now, false);
    let mut app = state.borrow_mut();
    let notice = app.update_notice.as_mut().unwrap();
    assert!(!notice.tick(now, false, UPDATE_NOTICE_DURATION));
    assert!(notice.tick(now + UPDATE_NOTICE_DURATION, true, UPDATE_NOTICE_DURATION));
    assert!(notice.text().contains("1.2.3"));
    let layout = settings.build(&app, null_mut());
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.text == "Preferências" && i.hint.contains("Nova versão"))
    );
    assert!(
        layout
            .items
            .iter()
            .any(|i| i.text == "Atualizações" && i.hint.contains("1.2.3"))
    );
    drop(app);
    assert!(
        sensors
            .borrow_mut()
            .next_action(Page::Sensors, &state)
            .is_none()
    );
    assert_eq!(
        cell.borrow_mut().next_action(Page::Settings, &state),
        Some(Action::None)
    );
}

#[test]
fn editing_is_reachable_from_root_and_sliders_only_commit_on_release() {
    let app = sample();
    let root = Model::new(Page::Root, 0).build(&app, null_mut());
    let edit = root
        .items
        .iter()
        .find(|i| i.action == Action::Cmd(EDIT_GRID))
        .unwrap();
    assert_eq!(edit.text, "Editar grade");
    assert!(edit.enabled() && finish(edit.action));
    for (page, track) in [
        (Page::Window, Track::Width),
        (Page::Window, Track::Dwell),
        (Page::Look, Track::Opacity),
    ] {
        let cell = view(&app, &Model::new(page, 0));
        let mut popup = cell.borrow_mut();
        let pos = popup
            .layout
            .items
            .iter()
            .position(|i| i.action == Action::Slide(track))
            .unwrap();
        let rect = popup.layout.items[pos].rect;
        assert!(rect.top >= popup.layout.top && rect.bottom <= BOTTOM);
        let (min, max) = track.limits();
        for value in min..=max {
            assert_eq!(track.value_at(rect, track.thumb(rect, value)), value);
        }
        let point = |x| {
            packed_point(POINT {
                x,
                y: rect.top + 10,
            })
        };
        popup.mouse(WM_LBUTTONDOWN, point(rect.left));
        assert_eq!(popup.layout.items[pos - 1].hint, track.label(min));
        popup.mouse(WM_MOUSEMOVE, point(rect.right + 50));
        assert_eq!(popup.layout.items[pos - 1].hint, track.label(max));
        assert!(popup.pending.is_none());
        popup.mouse(WM_LBUTTONUP, point(rect.right + 50));
        assert_eq!(popup.pending, Some(Action::Commit(track, max)));
        drop(popup);
        cell.borrow_mut().hover = Some(pos);
        let msg = MSG {
            wParam: VK_LEFT as WPARAM,
            ..Default::default()
        };
        assert!(key(null_mut(), std::ptr::dangling_mut(), &msg, &cell));
        assert_eq!(cell.borrow().pending, Some(Action::Commit(track, max - 1)));
    }
}

#[test]
fn pin_changes_the_window_style_while_the_topmost_quick_menu_is_open() {
    let _desktop = TEST_DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
    let owner = OwnedWindow(unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            w!("STATIC"),
            null(),
            WS_POPUP,
            -32000,
            -32000,
            100,
            100,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    });
    assert!(!owner.0.is_null());
    let app = sample();
    let cell = view(&app, &Model::new(Page::Window, 0));
    let (menu, _) = popup(owner.0, &cell).unwrap();
    unsafe {
        ShowWindow(owner.0, SW_SHOWNOACTIVATE);
        ShowWindow(menu.0, SW_SHOWNOACTIVATE);
    }
    let topmost =
        |hwnd| unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 };
    assert!(topmost(menu.0));
    assert!(!topmost(owner.0));
    for enabled in [true, false, true] {
        set_normal_z_order(owner.0, enabled, 0);
        assert_eq!(topmost(owner.0), enabled);
        assert!(unsafe { IsWindowVisible(menu.0) } != 0);
    }
}

#[test]
fn native_popup_routes_mouse_and_edit_changes_and_releases_its_window() {
    let app = sample();
    let cell = view(&app, &Model::new(Page::Grid, 0));
    let (guard, edit) = popup(null_mut(), &cell).unwrap();
    let hwnd = guard.0;
    let rect = cell
        .borrow()
        .layout
        .items
        .iter()
        .find(|i| i.action == Action::Grid(10, 10))
        .unwrap()
        .rect;
    let point = packed_point(POINT {
        x: rect.left + 3,
        y: rect.top + 3,
    });
    unsafe {
        SendMessageW(hwnd, WM_LBUTTONDOWN, 0, point);
        SendMessageW(hwnd, WM_LBUTTONUP, 0, point);
        assert_eq!(cell.borrow_mut().pending.take(), Some(Action::Grid(10, 10)));
        SetWindowTextW(edit, w!("CPU"));
        assert_eq!(
            cell.borrow_mut().pending.take(),
            Some(Action::Go(Page::Search))
        );
        drop(guard);
        assert_eq!(IsWindow(hwnd), 0);
        assert_eq!(IsWindow(edit), 0);
    }
}

#[test]
fn active_sensor_categories_stay_pinned_while_scrolling() {
    let mut app = sample();
    let mut model = Model::new(Page::Sensors, 0);
    app.board.panels = (CPU_USAGE_INDEX..=CUSTOM_LOSS).map(|id| vec![id]).collect();
    let cell = view(&app, &model);
    let mut pop = cell.borrow_mut();
    pop.scroll = pop.layout.limit();
    assert!(pop.scroll > 0);
    let tab = pop.hit(POINT { x: 305, y: 65 }).unwrap();
    assert_eq!(pop.layout.items[tab].action, Action::Filter(0));
    model.navigate(Page::Cell);
    model.sensor = Some(CPU_USAGE_INDEX);
    let layout = model.build(&app, null_mut());
    assert!(
        layout
            .items
            .iter()
            .any(|it| it.action == Action::Rename(CPU_USAGE_INDEX))
    );
}

#[test]
fn active_groups_follow_grid_slots_and_collapse_without_editing_the_board() {
    let mut app = sample();
    assert!(app.board.group(2, 0));
    app.board.toggle(LOW_INDEX, 0);
    assert!(app.board.merge(2, 1));
    assert!(app.board.move_panel(1, 99));
    let state = RefCell::new(app);
    let before = state.borrow().board.clone();
    let mut model = Model::new(Page::Sensors, 0);
    let build = |m: &Model| m.build(&state.borrow(), null_mut());
    let layout = build(&model);
    let titles = layout
        .items
        .iter()
        .filter(|i| i.style == Style::GroupHeader)
        .map(|i| i.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(titles, ["Célula 01  ·  Lista", "Célula 100  ·  Curvas"]);
    let members = |l: &model::Layout| {
        l.items
            .iter()
            .filter_map(|it| match it.action {
                Action::Edit(id) => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        members(&layout),
        [
            CPU_USAGE_INDEX,
            RAM_USED_INDEX,
            FRAME_SENSOR_START,
            LOW_INDEX
        ]
    );
    model.execute(null_mut(), &state, Action::Fold(CPU_USAGE_INDEX));
    assert_eq!(members(&build(&model)), [FRAME_SENSOR_START, LOW_INDEX]);
    model.execute(null_mut(), &state, Action::FoldAll(true));
    assert!(members(&build(&model)).is_empty());
    model.execute(null_mut(), &state, Action::FoldAll(false));
    assert_eq!(members(&build(&model)), members(&layout));
    assert!(state.borrow().board == before);
    assert!(!state.borrow().history.available(UNDO));
}

#[test]
fn about_menu_routes_only_the_three_public_links() {
    let mut app = sample();
    for elevated in [true, false] {
        app.elevated = elevated;
        let layout = Model::new(Page::About, 0).build(&app, null_mut());
        let links: Vec<_> = layout
            .items
            .iter()
            .filter(|item| item.body)
            .filter_map(|item| {
                let Action::Cmd(id) = item.action else {
                    return None;
                };
                assert!(item.enabled() && finish(item.action));
                Some((item.text.as_str(), about_url(id).unwrap()))
            })
            .collect();
        assert_eq!(
            links,
            [
                (
                    "Guia do painel",
                    "https://github.com/MrDoom11/ARGOS#guia-do-painel"
                ),
                (
                    "Versões no GitHub",
                    "https://github.com/MrDoom11/ARGOS/releases"
                ),
                ("Canal na Twitch", "https://www.twitch.tv/mr_doom11"),
            ]
        );
    }
    assert!(about_url(START_WITH_WINDOWS).is_none());
    assert!(about_url(usize::MAX).is_none());
}

#[test]
fn interactive_rows_and_sensor_tabs_have_icons() {
    let app = sample();
    let mut model = Model::new(Page::Root, 0);
    model.sensor = Some(CPU_USAGE_INDEX);
    for page in [
        Page::Sensors,
        Page::Grid,
        Page::Presets,
        Page::Look,
        Page::Cell,
        Page::Window,
        Page::Settings,
        Page::Logs,
        Page::Updates,
        Page::About,
        Page::Process,
        Page::Adapter,
        Page::Colors,
        Page::Group,
        Page::Merge,
        Page::Search,
    ] {
        model.page = page;
        for category in 0..if page == Page::Sensors { 9 } else { 1 } {
            model.category = category;
            let layout = model.build(&app, null_mut());
            for it in &layout.items {
                if it.enabled()
                    && (matches!(it.style, Style::Row | Style::GroupHeader)
                        || matches!(it.action, Action::Filter(_)))
                {
                    assert!(it.icon.is_some(), "{page:?} / {}", it.text);
                }
            }
        }
    }
}

#[test]
fn native_title_drag_moves_both_columns_and_right_click_restores_auto() {
    let app = sample();
    let cell = view(&app, &Model::new(Page::Sensors, 0));
    let (guard, _) = popup(null_mut(), &cell).unwrap();
    let hwnd = guard.0;
    let work = work_area(POINT { x: 0, y: 0 });
    let origin = POINT {
        x: work.left + 10,
        y: work.top + 10,
    };
    cell.borrow_mut().placement.automatic = origin;
    position(hwnd, &cell);
    let point = |x, y| packed_point(POINT { x, y });
    let rect = || {
        let mut r = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut r);
        }
        r
    };
    unsafe {
        SendMessageW(hwnd, WM_LBUTTONDOWN, 1, point(57, 22));
        SendMessageW(hwnd, WM_MOUSEMOVE, 1, point(107, 57));
        SendMessageW(hwnd, WM_LBUTTONUP, 0, point(57, 22));
    }
    assert_eq!((rect().left, rect().top), (origin.x + 50, origin.y + 35));
    assert!(cell.borrow().pending.is_none());
    assert!(cell.borrow().placement.manual.is_some());
    cell.borrow_mut().width = LEFT;
    position(hwnd, &cell);
    cell.borrow_mut().width = LEFT + RIGHT;
    position(hwnd, &cell);
    assert_eq!((rect().left, rect().top), (origin.x + 50, origin.y + 35));
    unsafe {
        SendMessageW(hwnd, WM_RBUTTONUP, 0, point(56, 24));
    }
    assert!(cell.borrow().placement.manual.is_none());
    assert_eq!((rect().left, rect().top), (origin.x, origin.y));
    assert!(!Placement::title(&cell.borrow(), POINT { x: 230, y: 25 }));
    assert!(!Placement::title(&cell.borrow(), POINT { x: 100, y: 74 }));
    assert!(Placement::title(&cell.borrow(), POINT { x: 354, y: 25 }));
}

#[test]
fn recording_page_and_timeline_refresh_without_changing_the_grid() {
    let state = RefCell::new(sample());
    let board = state.borrow().board.clone();
    let mut model = Model::new(Page::Settings, 0);
    let settings = model.build(&state.borrow(), null_mut());
    assert!(
        settings
            .items
            .iter()
            .any(|i| !i.body && i.text == "Logs" && i.action == Action::Go(Page::Logs))
    );
    model.navigate(Page::Logs);
    let cell = view(&state.borrow(), &model);
    for id in [
        LOG_HOTKEY,
        LOG_TOGGLE,
        LOG_FOLDER,
        LOG_ANALYZE,
        LOG_SETTINGS,
    ] {
        assert!(
            cell.borrow()
                .layout
                .items
                .iter()
                .any(|i| i.action == Action::Cmd(id))
        );
    }
    assert!(!state.borrow().log.active());
    for opened in [true, false] {
        let app = state.borrow();
        let mut timeline = app.log.timeline.lock().unwrap();
        timeline.events.push_front(crate::recording::Event {
            name: "teste.exe".into(),
            pid: 1234,
            opened,
            time: "20:10:05.000".into(),
        });
        timeline.revision += 1;
    }
    let mut popup = cell.borrow_mut();
    popup.scroll = 20;
    assert_eq!(popup.next_action(model.page, &state), None);
    popup.scroll = 0;
    popup.pressed = Some(0);
    assert_eq!(popup.next_action(model.page, &state), None);
    popup.pressed = None;
    assert_eq!(popup.next_action(model.page, &state), Some(Action::None));
    popup.layout = model.build(&state.borrow(), null_mut());
    assert_eq!(popup.next_action(model.page, &state), None);
    for text in ["Abriu", "Fechou", "teste.exe", "PID 1234"] {
        assert!(
            popup
                .layout
                .items
                .iter()
                .any(|i| i.text.contains(text) || i.hint.contains(text))
        );
    }
    model.navigate(Page::Logs);
    model.back();
    assert_eq!(model.page, Page::Root);
    model.navigate(Page::Updates);
    model.navigate(Page::Logs);
    model.back();
    assert_eq!(model.page, Page::Root);
    model.navigate(Page::Search);
    for word in ["log", "timeline", "telemetria", "linha do tempo"] {
        model.filter = word.into();
        let layout = model.build(&state.borrow(), null_mut());
        assert!(
            layout
                .items
                .iter()
                .any(|i| i.body && i.action == Action::Go(Page::Logs))
        );
    }
    assert_eq!(state.borrow().board, board);
}
