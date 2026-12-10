//! Deshacer y rehacer, copiar y pegar, y la distribución de los paneles.

use super::{frame, open, test_config};
use crate::config::{MouseAction, MouseBinding, SourceKind};
use crate::ui::main_view::Shell;
use gpui_kit::{AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions, px, size};

#[gpui_kit::test]
fn undo_and_redo_canvas_scene_and_source_edits(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    main.update(cx, |m, cx| {
        let first = m.config.active_scene;
        assert!(!m.can_undo());
        let id = m.add_source("Color".into(), SourceKind::Color { rgb: 0x112233 }, cx);
        m.fit_to_canvas(id, cx); // Parte de «añadir»: no es un paso aparte.
        m.test_drag((960., 540.), (1060., 640.), false, cx);
        m.source_mut(id).unwrap().visible = false;
        m.scene_changed(cx);

        m.undo(cx);
        assert!(m.source(id).unwrap().visible);
        m.undo(cx);
        assert_eq!(m.source(id).unwrap().x, 0., "deshace el arrastre en el lienzo");
        assert_eq!(m.selected, Some(id), "selecciona lo que ha cambiado");
        m.undo(cx);
        assert!(m.source(id).is_none(), "deshace añadir la fuente");
        assert!(!m.can_undo());

        m.redo(cx);
        m.redo(cx);
        m.redo(cx);
        assert!(!m.can_redo());
        let s = m.source(id).unwrap();
        assert_eq!((s.x, s.visible), (100., false));

        // Escenas: crear y renombrar.
        m.add_scene(cx);
        let second = m.config.active_scene;
        m.rename_scene("Pantalla completa".into(), cx);
        m.undo(cx);
        assert_eq!(m.config.active_scene().name, "Escena 2");
        m.undo(cx);
        assert_eq!(m.config.scenes.len(), 1);
        assert_eq!(m.config.active_scene, first, "vuelve a la escena que había");
        m.redo(cx);
        assert_eq!(m.config.active_scene, second);
    });
    cx.update_window(handle, |_, window, cx| frame(window, cx)).unwrap();
}

#[gpui_kit::test]
fn copy_and_paste_sources_and_scenes(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    cx.update_window(handle, |_, window, cx| {
        main.update(cx, |m, cx| {
            let first = m.config.active_scene;
            let id = m.add_source("Color".into(), SourceKind::Color { rgb: 0x112233 }, cx);
            assert!(!m.has_clip());

            m.copy_source(id, window, cx);
            m.paste(cx);
            let sources = &m.config.active_scene().sources;
            assert_eq!(sources.len(), 2);
            let copy = &sources[1];
            assert_ne!(copy.id, id);
            assert_eq!(copy.name, "Color (copia)");
            assert_eq!((copy.x, copy.y), (24., 24.), "desplazada para que se vea");
            assert_eq!(m.selected, Some(copy.id));
            let original_ids = [id, copy.id];

            m.copy_scene(first, window, cx);
            m.paste(cx);
            assert_eq!(m.config.scenes.len(), 2);
            assert_ne!(m.config.active_scene, first);
            let pasted = m.config.active_scene();
            assert_eq!(pasted.name, "Escena (copia)");
            assert_eq!(pasted.sources.len(), 2);
            assert!(pasted.sources.iter().all(|s| !original_ids.contains(&s.id)), "ids nuevos");
            assert_ne!(pasted.sources[0].id, pasted.sources[1].id);

            // Pegar también se deshace.
            m.undo(cx);
            assert_eq!(m.config.scenes.len(), 1);
            assert_eq!(m.config.active_scene, first);
            m.undo(cx);
            assert_eq!(m.config.active_scene().sources.len(), 1);
        });
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| frame(window, cx)).unwrap();
}

/// Los anchos que se guardaban antes de poder mover los paneles siguen valiendo
/// para la distribución de siempre.
#[gpui_kit::test]
#[cfg_attr(not(debug_assertions), ignore = "los selectores de depuración sólo existen en debug")]
fn saved_column_widths_seed_the_default_layout(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut config = test_config();
    config.ui.dock_columns = vec![260., 300., 300., 300., 220.];
    let (handle, shell) = cx
        .update(|cx| {
            let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Shell::new(config, window, cx)))
        })
        .expect("open window");
    for _ in 0..2 {
        cx.update_window(handle, |_, window, cx| frame(window, cx)).unwrap();
    }
    let main = shell.read_with(cx, |shell, _| shell.main().clone());
    let mut vcx = gpui_kit::VisualTestContext::from_window(handle, cx);
    let width = |cx: &mut gpui_kit::VisualTestContext, selector: &'static str| {
        f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).size.width)
    };
    let (scenes, controls) = (width(&mut vcx, "panel-Escenas"), width(&mut vcx, "panel-Controles"));
    assert!((scenes - 260.).abs() <= 2., "{scenes}");
    assert!((controls - 220.).abs() <= 2., "{controls}");
    main.update(&mut vcx, |m, _| m.engine.shutdown());
}

/// Lo que se mueve se guarda y se restaura al volver a abrir; «Restablecer
/// paneles» vuelve a la distribución de siempre.
#[gpui_kit::test]
fn moved_panels_are_saved_restored_and_reset(cx: &mut TestAppContext) {
    use super::super::panels::PanelKind;
    let (handle, shell) = super::open_shell(cx, test_config());
    let main = shell.read_with(cx, |shell, _| shell.main().clone());
    let groups = |cx: &mut TestAppContext, shell: &Entity<Shell>| {
        shell.read_with(cx, |s, cx| (s.panel_group(PanelKind::Mixer, cx), s.panel_group(PanelKind::Scenes, cx)))
    };
    let (mixer, scenes) = groups(cx, &shell);
    assert!(mixer.is_some() && mixer != scenes, "cada uno en su sitio");
    assert!(main.read_with(cx, |m, _| m.config.ui.dock_layout.is_none()), "abrir no guarda nada");
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.move_panel_into(PanelKind::Mixer, PanelKind::Scenes, window, cx));
        frame(window, cx);
    })
    .unwrap();
    let (mixer, scenes) = groups(cx, &shell);
    assert_eq!(mixer, scenes, "de pestaña junto a escenas");
    let config = main.read_with(cx, |m, _| m.config.clone());
    assert!(config.ui.dock_layout.is_some(), "se guarda");

    // Otra ventana con esa configuración: el mezclador sigue junto a escenas.
    let (again_handle, again) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| Shell::new(config.clone(), window, cx))
            })
        })
        .expect("open window");
    cx.update_window(again_handle, |_, window, cx| frame(window, cx)).unwrap();
    let (mixer, scenes) = groups(cx, &again);
    assert!(mixer.is_some());
    assert_eq!(mixer, scenes, "se restaura");
    again.update(cx, |s, cx| s.main().update(cx, |m, _| m.engine.shutdown()));

    // Restablecer: cada uno en su sitio y nada guardado.
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.reset_panels(window, cx));
        frame(window, cx);
    })
    .unwrap();
    let (mixer, scenes) = groups(cx, &shell);
    assert!(mixer.is_some() && mixer != scenes);
    assert!(main.read_with(cx, |m, _| m.config.ui.dock_layout.is_none()));
    main.update(cx, |m, _| m.engine.shutdown());
}

/// Un panel web aparece de pestaña con el chat; su X lo cierra (sigue en la
/// configuración, cerrado), se reabre, se restaura en otra ventana y se borra.
#[gpui_kit::test]
fn web_panels_dock_close_reopen_and_restore(cx: &mut TestAppContext) {
    use super::super::panels::PanelKind;
    let (handle, shell) = super::open_shell(cx, test_config());
    let main = shell.read_with(cx, |shell, _| shell.main().clone());
    let redraw = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| frame(window, cx)).unwrap();
        cx.run_until_parked();
    };
    let id = main.update(cx, |m, cx| {
        let id = m.config.ui.add_web_dock("Alertas", "https://example.com/alerts");
        m.settings_changed(cx);
        id
    });
    redraw(cx);
    let groups = |cx: &mut TestAppContext, shell: &Entity<Shell>| {
        shell.read_with(cx, |s, cx| (s.web_panel_group(id, cx), s.panel_group(PanelKind::Chat, cx)))
    };
    let (web, chat) = groups(cx, &shell);
    assert!(web.is_some());
    assert_eq!(web, chat, "de pestaña con el chat");
    assert!(main.read_with(cx, |m, _| m.config.ui.dock_layout.is_some()), "la distribución con el panel se guarda");

    // Su X: sale del dock y queda cerrado, no borrado.
    cx.update_window(handle, |_, window, cx| shell.update(cx, |s, cx| s.close_web_panel(id, window, cx))).unwrap();
    redraw(cx);
    assert_eq!(groups(cx, &shell).0, None);
    main.read_with(cx, |m, _| {
        assert_eq!(m.config.ui.web_docks.len(), 1);
        assert!(!m.config.ui.web_docks[0].open);
    });

    // Reabierto (el interruptor de Ajustes): vuelve junto al chat.
    main.update(cx, |m, cx| {
        m.config.ui.web_docks[0].open = true;
        m.settings_changed(cx);
    });
    redraw(cx);
    let (web, chat) = groups(cx, &shell);
    assert!(web.is_some());
    assert_eq!(web, chat);

    // Otra ventana con esta configuración: el panel sigue donde estaba.
    let config = main.read_with(cx, |m, _| m.config.clone());
    let (again_handle, again) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Shell::new(config, window, cx)))
        })
        .expect("open window");
    cx.update_window(again_handle, |_, window, cx| frame(window, cx)).unwrap();
    let (web, chat) = groups(cx, &again);
    assert!(web.is_some(), "se restaura");
    assert_eq!(web, chat);
    again.update(cx, |s, cx| s.main().update(cx, |m, _| m.engine.shutdown()));

    // Restablecer los paneles lo deja junto al chat.
    cx.update_window(handle, |_, window, cx| shell.update(cx, |s, cx| s.reset_panels(window, cx))).unwrap();
    redraw(cx);
    let (web, chat) = groups(cx, &shell);
    assert!(web.is_some());
    assert_eq!(web, chat);
    assert_eq!(main.read_with(cx, |m, _| m.config.ui.web_docks.len()), 1, "restablecer no lo borra");

    // Borrado en Ajustes: fuera del dock.
    main.update(cx, |m, cx| {
        m.config.ui.web_docks.clear();
        m.settings_changed(cx);
    });
    redraw(cx);
    assert_eq!(groups(cx, &shell).0, None);
    main.update(cx, |m, _| m.engine.shutdown());
}

/// Un panel sale a su propia ventana (pegada a la principal) y vuelve; se
/// recuerda al volver a abrir y «Restablecer paneles» lo devuelve a su sitio.
#[gpui_kit::test]
fn panels_move_to_their_own_window_and_back(cx: &mut TestAppContext) {
    use super::super::panels::PanelKind;
    let (handle, shell) = super::open_shell(cx, test_config());
    let main = shell.read_with(cx, |shell, _| shell.main().clone());
    let toggle = |cx: &mut TestAppContext, kind: PanelKind| {
        cx.update_window(handle, |_, window, cx| shell.update(cx, |s, cx| s.toggle_float_panel(kind, window, cx))).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| frame(window, cx)).unwrap();
    };
    toggle(cx, PanelKind::Mixer);
    let float = shell.read_with(cx, |s, cx| {
        assert_eq!(s.panel_group(PanelKind::Mixer, cx), None, "fuera del dock");
        s.float_window(PanelKind::Mixer, cx)
    });
    let float = float.expect("en su ventana");
    cx.update_window(float, |_, window, cx| frame(window, cx)).expect("la ventana se pinta");
    let config = main.read_with(cx, |m, _| m.config.clone());
    let saved = config.ui.floating_panels.iter().find(|f| f.panel == "mixer").expect("se recuerda");
    assert!(saved.attached, "se abre pegada a la principal");

    // Al volver a abrir: el mezclador, otra vez en su ventana y no en el dock.
    let (again_handle, again) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Shell::new(config, window, cx)))
        })
        .expect("open window");
    cx.run_until_parked();
    cx.update_window(again_handle, |_, window, cx| frame(window, cx)).unwrap();
    again.read_with(cx, |s, cx| {
        assert_eq!(s.panel_group(PanelKind::Mixer, cx), None);
        assert!(s.float_window(PanelKind::Mixer, cx).is_some(), "se restaura");
        assert!(s.panel_group(PanelKind::Scenes, cx).is_some());
    });
    again.update(cx, |s, cx| s.main().update(cx, |m, _| m.engine.shutdown()));

    // De vuelta: al dock, junto a fuentes, y la ventana se cierra.
    toggle(cx, PanelKind::Mixer);
    shell.read_with(cx, |s, cx| {
        assert!(s.panel_group(PanelKind::Mixer, cx).is_some());
        assert!(s.float_window(PanelKind::Mixer, cx).is_none());
    });
    assert!(cx.update_window(float, |_, _, _| ()).is_err(), "la ventana se ha cerrado");
    assert!(main.read_with(cx, |m, _| m.config.ui.floating_panels.is_empty()));

    // El chat fuera y «Restablecer paneles»: vuelve a su sitio de siempre.
    toggle(cx, PanelKind::Chat);
    assert_eq!(shell.read_with(cx, |s, cx| s.panel_group(PanelKind::Chat, cx)), None);
    cx.update_window(handle, |_, window, cx| shell.update(cx, |s, cx| s.reset_panels(window, cx))).unwrap();
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(s.panel_group(PanelKind::Chat, cx).is_some());
        assert!(s.float_window(PanelKind::Chat, cx).is_none());
    });
    assert!(main.read_with(cx, |m, _| m.config.ui.floating_panels.is_empty()));
    main.update(cx, |m, _| m.engine.shutdown());
}

#[gpui_kit::test]
fn mouse_buttons_are_learned_and_run_their_action(cx: &mut TestAppContext) {
    let (_, main) = open(cx);
    main.update(cx, |m, cx| {
        let first = m.config.active_scene;
        // Sin asignar, un botón no hace nada.
        m.mouse_button_pressed(4, cx);
        assert!(m.config.mouse_buttons.is_empty());

        m.learn_mouse_button(true, cx);
        m.mouse_button_pressed(4, cx);
        assert!(!m.mouse_learning, "se asigna el primer botón que se pulsa");
        assert_eq!(m.config.mouse_buttons, vec![MouseBinding { button: 4, action: MouseAction::NextScene }]);
        assert_eq!(m.config.active_scene, first, "asignarlo no lo ejecuta");

        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.active_scene, first, "con una sola escena no cambia");
        m.add_scene(cx);
        let second = m.config.active_scene;
        m.add_scene(cx);
        let third = m.config.active_scene;
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.active_scene, first, "de la última vuelve a la primera");

        m.set_mouse_action(4, MouseAction::PreviousScene, cx);
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.active_scene, third, "de la primera va a la última");

        m.set_mouse_action(4, MouseAction::LastScene, cx);
        m.run_mouse_action(MouseAction::Scene(second), cx);
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.active_scene, third, "vuelve a la de antes");
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.active_scene, second, "y otra vez alterna");

        let muted = m.config.audio.mic_muted;
        m.set_mouse_action(4, MouseAction::ToggleMic, cx);
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.audio.mic_muted, !muted);

        // Un botón ya asignado no se duplica al volver a asignarlo.
        m.learn_mouse_button(true, cx);
        m.mouse_button_pressed(4, cx);
        assert_eq!(m.config.mouse_buttons.len(), 1);
        assert_eq!(m.config.audio.mic_muted, !muted, "mientras se asigna, no ejecuta su acción");

        m.remove_mouse_button(4, cx);
        assert!(m.config.mouse_buttons.is_empty());
    });
}

#[gpui_kit::test]
fn sources_reorder_by_dragging_them_in_the_list(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let ids = main.update(cx, |m, cx| {
        ["Fondo", "Cámara", "Título"].map(|name| m.add_source(name.into(), SourceKind::Color { rgb: 0 }, cx))
    });
    let order = |main: &gpui_kit::Entity<crate::ui::main_view::MainView>, cx: &mut gpui_kit::VisualTestContext| {
        main.read_with(cx, |m, _| m.config.active_scene().sources.iter().map(|s| s.id).collect::<Vec<_>>())
    };
    let mut cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    let drag = |cx: &mut gpui_kit::VisualTestContext, from: usize, to: usize| {
        cx.update(frame);
        let row = |cx: &mut gpui_kit::VisualTestContext, ix: usize| {
            cx.debug_bounds(format!("source-row-{ix}").leak()).expect("fila de la fuente").center()
        };
        let (start, end) = (row(cx, from), row(cx, to));
        let none = gpui_kit::Modifiers::none();
        cx.simulate_mouse_down(start, gpui_kit::MouseButton::Left, none);
        for step in 1..=4 {
            let t = step as f32 / 4.;
            let at = gpui_kit::point(start.x, start.y + (end.y - start.y) * t);
            cx.simulate_mouse_move(at, gpui_kit::MouseButton::Left, none);
        }
        cx.simulate_mouse_up(end, gpui_kit::MouseButton::Left, none);
    };
    let [fondo, camara, titulo] = ids;
    // La lista muestra delante lo último: «Título», «Cámara», «Fondo».
    drag(&mut cx, 2, 0);
    assert_eq!(order(&main, &mut cx), [camara, titulo, fondo], "«Fondo» sube y queda delante");
    drag(&mut cx, 0, 1);
    assert_eq!(order(&main, &mut cx), [camara, fondo, titulo], "y baja un puesto");
    main.update(&mut cx, |m, cx| {
        assert_eq!(m.selected, Some(fondo), "queda elegida la que se arrastra");
        m.undo(cx);
        assert_eq!(m.config.active_scene().sources.iter().map(|s| s.id).collect::<Vec<_>>(), [camara, titulo, fondo]);
        m.engine.shutdown();
    });
}
