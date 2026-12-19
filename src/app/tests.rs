    #[test]
    fn autodetect_panel_controls_counts_without_seeking_or_painting() {
        let clip=test_clip().expect("video fixture");let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);let before=app.t;
        assert!(!app.detect.panel);assert_eq!(app.detection_sample_count(),Some(64));
        app.activate(Action::Autodetect);
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            let p=app.detection_panel_rect();let count=app.detection_samples_track();
            assert!(count.x+count.w<app.detection_area_button().x);
            assert!(app.content_rect(0).y>=p.y+p.h);
            app.mouse_down(count.x+count.w,count.y+4.);app.mouse_up();
            assert_eq!(app.detection_sample_count(),None);
            assert!(!app.detect.samples_drag);
        }
        assert_eq!(app.t,before);assert!(!app.mask_page.painting);
        app.activate(Action::Autodetect);assert!(!app.detect.panel);
    }

    #[test]
    fn mask_detection_defaults_to_entire_source_independently_of_playhead() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.videos[0].info.duration=134.;app.t=70.;
        app.begin_editor(false,None);
        let range=app.detect.range.unwrap();
        assert_eq!(range,crate::watermark::Range{start:0.,end:134.});
        let times=range.samples(134.,60.).unwrap();
        assert_eq!(times[0],0.);
        assert!(*times.last().unwrap()>133.9);
    }

    #[test]
    fn mask_detection_range_drag_does_not_seek_and_whole_clip_resets_it() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.activate(Action::Tool(WorkspacePage::Process));app.begin_editor(false,None);
        app.activate(Action::MaskMode(true));
        let duration=app.videos[0].info.duration;let playhead=app.t;let track=app.detection_track();
        assert!(app.detection_press(track.x,track.y+6.));
        app.cursor_moved(track.x+track.w*0.25,track.y+6.);app.mouse_up();
        let range=app.detect.range.unwrap();assert!(range.start>0.&&range.end<=duration);
        assert_eq!(app.t,playhead,"selection edits must not move the playhead");
        // On the Process page Whole clip is the setup column's button.
        let whole=app.embedded_editor_controls().into_iter().find(|c|matches!(c.action,Action::DetectRange(1))).unwrap();
        app.activate(whole.action);
        assert_eq!(app.detect.range,Some(crate::watermark::Range{start:0.,end:duration}));
        app.finish_editor(false);assert!(app.detect.range.is_none()&&app.detect.drag.is_none());
    }

    #[test]
    fn processor_mask_editor_keeps_shell_and_limits_paint_to_canvas() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        let tabs_before = app.mode_selector().rect;
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.activate(Action::MaskMode(false));
        let tabs_during = app.mode_selector().rect;
        assert_eq!((tabs_before.x,tabs_before.w),(tabs_during.x,tabs_during.w));
        assert!(app.processors.open && app.mask_mode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process);
        let canvas = app.canvas();
        app.cursor = (canvas.x + canvas.w + 10., canvas.y + 30.);
        app.cursor_inside = true;
        assert!(!app.brush_cursor_visible());
        let picture = app.content_rect(0);
        app.mouse_down(picture.x + picture.w/2., picture.y + picture.h/2.);
        assert!(app.mask_page.painting);
        app.mouse_up();
        let apply = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action,Action::ApplyEdit)).unwrap();
        app.mouse_down(apply.r.x + apply.r.w/2.,apply.r.y + apply.r.h/2.);
        assert!(app.processors.open && !app.mask_mode);
        assert!(app.processors.binding("test.processor","mask").unwrap().mask.is_some());
    }

    #[test]
    fn process_mask_editor_works_in_place() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.zoom = 2.;
        let before = app.content_rect(0);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.activate(Action::MaskMode(false));
        app.tick(0., (1280., 800.), 1.);
        assert!(app.inplace_mask());
        let during = app.content_rect(0);
        assert_eq!((before.x, before.y, before.w, before.h), (during.x, during.y, during.w, during.h), "the picture and its zoom stay put");
        // The tools sit on the bar under the picture, never over it.
        let (bar, canvas) = (app.processors.tool_bar(app.page_viewport()).r, app.canvas());
        assert!(bar.y >= canvas.y + canvas.h - 0.5);
        let controls = app.embedded_editor_controls();
        let on_bar = |want: fn(&Action) -> bool| {
            let c = controls.iter().find(|c| want(&c.action)).unwrap();
            contains(bar, c.r.x, c.r.y) && c.r.x + c.r.w <= bar.x + bar.w
        };
        assert!(on_bar(|a| matches!(a, Action::UndoMask)) && on_bar(|a| matches!(a, Action::RedoMask))
            && on_bar(|a| matches!(a, Action::ResetEdit))
            && on_bar(|a| matches!(a, Action::CancelEdit))
            && on_bar(|a| matches!(a, Action::ApplyEdit)));
        // Discard and Save close the bar; Paint | Erase are the column's.
        let label = |want: fn(&Action) -> bool| controls.iter().find(|c| want(&c.action)).unwrap().label.clone();
        assert_eq!((label(|a| matches!(a, Action::CancelEdit)), label(|a| matches!(a, Action::ApplyEdit))), ("Cancel".into(), "Save".into()));
        let side = app.processors.side_rect(app.vp);
        let erase = controls.iter().find(|c| matches!(c.action, Action::Erase(true))).unwrap();
        assert!(!contains(bar, erase.r.x, erase.r.y) && contains(side, erase.r.x, erase.r.y), "Erase is in the column");
        let count = |app: &App| app.masks[0].as_ref().unwrap().pixels.iter().filter(|&&p| p != 0).count();
        let (cx, cy) = (canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.);
        app.mouse_down(cx, cy); app.mouse_up();
        let painted = count(&app);
        assert!(painted > 0);
        app.key(Key::Char('e'));
        app.mouse_down(cx, cy); app.mouse_up();
        assert_eq!(count(&app), 0, "the eraser takes the same footprint back");
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), painted);
        app.key(Key::Char('b'));
        let total = app.masks[0].as_ref().unwrap().pixels.len();
        app.activate(Action::InvertMask);
        assert_eq!(count(&app), total - painted);
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), painted, "invert is one undo step");
        // Overlay shows only the painted pixels; Hidden draws no mask at all.
        let styles = |app: &mut App| app.tick(0., (1280., 800.), 1.).items.iter().filter_map(|i| match i { Item::Mask { style, .. } => Some(*style), _ => None }).collect::<Vec<_>>();
        let all = |v: Vec<f32>, want: f32| !v.is_empty() && v.iter().all(|s| *s == want);
        assert!(all(styles(&mut app), 1.));
        // The view is the canvas's selector, not a column setting.
        let (canvas, side) = (app.canvas(), app.processors.side_rect(app.vp));
        let mask_view = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action, Action::MaskView(1))).unwrap();
        assert!(contains(canvas, mask_view.r.x, mask_view.r.y) && !contains(side, mask_view.r.x, mask_view.r.y));
        assert!(!app.mask_panel_controls().iter().any(|c| matches!(c.action, Action::MaskView(_))));
        app.mouse_down(mask_view.r.x + mask_view.r.w / 2., mask_view.r.y + mask_view.r.h / 2.); app.mouse_up();
        assert_eq!(app.mask_page.view, 1);
        app.activate(Action::MaskView(0));
        app.activate(Action::MaskView(1));
        assert!(all(styles(&mut app), 2.));
        app.activate(Action::MaskView(2));
        assert!(styles(&mut app).is_empty());
        app.activate(Action::BrushPreset(32));
        assert_eq!(app.mask_page.brush_diameter, 32.);
        // Leaving with strokes pending asks first, in the tools' place.
        assert!(app.mask_dirty());
        app.key(Key::Escape);
        assert_eq!(app.mask_page.leave_prompt, Some(Leave::Close));
        assert!(app.editor.is_some() && app.embedded_editor_controls().len() == 3);
        app.mouse_down(cx, cy); app.mouse_up();
        assert_eq!(count(&app), painted, "nothing paints while the question is up");
        app.key(Key::Escape);
        assert!(app.mask_page.leave_prompt.is_none() && app.editor.is_some(), "Esc keeps editing");
        app.activate(Action::Tool(WorkspacePage::Sources));
        assert_eq!(app.mask_page.leave_prompt, Some(Leave::Tool(WorkspacePage::Sources)));
        assert!(app.processors.open && app.editor.is_some(), "the tab waits for the answer");
        app.activate(Action::LeaveKeep);
        assert!(app.mask_page.leave_prompt.is_none() && app.editor.is_some());
        app.activate(Action::UndoMask);
        assert!(!app.mask_dirty(), "back at the opened mask there is nothing to ask about");
        app.activate(Action::RedoMask);
        let done = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action, Action::ApplyEdit)).unwrap();
        app.mouse_down(done.r.x + 5., done.r.y + 5.);
        assert!(app.processors.open && !app.mask_mode);
        assert_eq!(app.processors.binding("test.processor", "mask").unwrap().mask.unwrap().iter().filter(|&&p| p != 0).count(), painted);
        let after = app.content_rect(0);
        assert_eq!((before.x, before.y, before.w, before.h), (after.x, after.y, after.w, after.h), "and Done leaves the view where it was");
    }

    #[test]
    fn mask_reset_returns_to_the_loaded_mask_and_brackets_size_the_brush() {
        let clip = test_clip().expect("video test fixture");
        let dir = std::env::temp_dir().join(format!("abner_reset_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("clip.mp4");
        std::fs::copy(&clip, &video).unwrap();
        let mut app = mk_app(&video, 1);
        let (w, h) = (app.videos[0].info.width, app.videos[0].info.height);
        let mut sidecar = vec![0u8; (w * h) as usize]; sidecar[..64].fill(255);
        mask::save(&mask::output_path(&video), w, h, &sidecar).unwrap();
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.activate(Action::MaskMode(false));
        app.tick(0., (1280., 800.), 1.);
        assert!(app.control_dead(&Action::ResetEdit), "nothing to reset yet");
        // [ ] size the brush while painting, not playback speed.
        let (size, speed) = (app.mask_page.brush_diameter, app.speed);
        app.key(Key::Char(']'));
        assert!(app.mask_page.brush_diameter > size && app.speed == speed);
        app.key(Key::Char('['));
        assert!((app.mask_page.brush_diameter - size).abs() < 1e-3);
        // Paint, save, reopen: Reset still goes back to the sidecar it loaded.
        let canvas = app.canvas();
        app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
        app.activate(Action::ApplyEdit);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        assert_ne!(*app.masks[0].as_ref().unwrap().pixels, sidecar);
        assert!(!app.control_dead(&Action::ResetEdit));
        app.activate(Action::ResetEdit);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, sidecar);
        app.activate(Action::UndoMask);
        assert_ne!(*app.masks[0].as_ref().unwrap().pixels, sidecar, "Reset is one undo step");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mask_bar_saves_only_a_painted_mask_and_a_review_applies_on_the_bar() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.tick(0., (1280., 800.), 1.);
        let pair = |app: &App| {
            let c = app.embedded_editor_controls();
            let bar = app.processors.tool_bar(app.page_viewport()).r;
            let mut on: Vec<_> = c.into_iter().filter(|c| contains(bar, c.r.x, c.r.y)).collect();
            on.sort_by(|a, b| a.r.x.total_cmp(&b.r.x));
            let n = on.len();
            (on[n - 2].label.clone(), on[n - 1].label.clone(), on[n - 1].action)
        };
        assert_eq!(pair(&app).0, "Cancel");
        assert!(app.control_dead(&Action::ApplyEdit), "nothing painted: Save is dead");
        app.activate(Action::ApplyEdit);
        assert!(app.editor.is_some(), "and does nothing");
        // A review: Discard | Apply, and Apply adds it to the mask.
        let len = app.masks[0].as_ref().unwrap().pixels.len();
        let mut found = vec![0; len]; found[..500].fill(255);
        app.apply_watermark(crate::watermark::Proposal { pixels: found, samples: 64, evidence: None, barely_changes: false }, None);
        let (discard, apply, action) = pair(&app);
        assert_eq!((discard.as_str(), apply.as_str()), ("Discard", "Apply"));
        assert!(matches!(action, Action::DetectAccept));
        let label = app.tick(0., (1280., 800.), 1.).items.into_iter().any(|i| matches!(i, Item::Text(t) if t.text.starts_with("AUTOMATIC MASK RESULT")));
        assert!(label, "the canvas names a result under review");
        app.activate(action);
        assert!(app.detect.result.is_none() && app.mask_painted());
        assert_eq!(pair(&app).1, "Save");
        assert!(!app.control_dead(&Action::ApplyEdit));
        app.activate(Action::ApplyEdit);
        assert!(app.editor.is_none());
        assert!(app.processors.binding("test.processor", "mask").unwrap().mask.is_some());
    }

    #[test]
    fn leaving_a_painted_mask_applies_or_discards_on_the_answer() {
        let clip = test_clip().expect("video test fixture");
        for apply in [true, false] {
            let mut app = mk_app(&clip, 1);
            app.activate(Action::Tool(WorkspacePage::Process));
            app.tick(0., (1280., 800.), 1.);
            app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
            app.activate(Action::MaskMode(false));
            app.tick(0., (1280., 800.), 1.);
            // An untouched mask leaves without a question.
            assert!(!app.guard_leave(Leave::Close));
            let canvas = app.canvas();
            app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
            app.activate(Action::Tool(WorkspacePage::Sources));
            assert_eq!(app.mask_page.leave_prompt, Some(Leave::Tool(WorkspacePage::Sources)));
            app.activate(if apply { Action::LeaveApply } else { Action::LeaveDiscard });
            assert!(app.editor.is_none() && !app.processors.open, "the held tab switch goes through");
            assert_eq!(app.processors.binding("test.processor", "mask").is_some_and(|b| b.mask.is_some()), apply);
        }
    }

    #[test]
    fn autodetect_in_place_sets_up_reviews_and_adds() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        let picture = app.content_rect(0);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.activate(Action::MaskMode(true));
        app.tick(0., (1280., 800.), 1.);
        assert!(app.autodetect_setup());
        let during = app.content_rect(0);
        assert_eq!((picture.y, picture.h), (during.y, during.h), "the setup never moves or covers the picture");
        // The range is on the real transport, the run on the bar under the picture.
        let (track, timeline, bar) = (app.detection_track(), app.processors.timeline(app.page_viewport()), app.processors.tool_bar(app.page_viewport()).r);
        assert_eq!((track.x, track.w), (timeline.x, timeline.w));
        // Detect is the column's call to action; the bar keeps the edit's own buttons.
        let detect = app.embedded_editor_controls().into_iter().find(|c| matches!(c.action, Action::DetectRun)).unwrap();
        let side = app.processors.side_rect(app.vp);
        assert!(detect.label == "Detect" && contains(side, detect.r.x, detect.r.y));
        assert_eq!(app.embedded_editor_controls().iter().filter(|c| matches!(c.action, Action::DetectRun)).count(), 1);
        assert!(app.embedded_editor_controls().iter().any(|c| matches!(c.action, Action::ApplyEdit) && contains(bar, c.r.x, c.r.y)));
        // A press away from the handles still scrubs; on one it drags the range.
        assert!(!app.detection_press(track.x + track.w / 2., track.y));
        assert!(app.detection_press(track.x + track.w, track.y));
        app.cursor_moved(track.x + track.w / 2., track.y);
        app.mouse_up();
        assert!(!app.detection_range_whole());
        app.activate(Action::DetectRange(1));
        assert!(app.detection_range_whole());
        app.activate(Action::DetectWhere(true));
        assert!(app.detect.area.is_some() && app.detect.area_visible);
        app.activate(Action::DetectWhere(false));
        assert!(app.detect.area.is_none());
        // No brush while the setup is up.
        let canvas = app.canvas();
        app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
        let count = |app: &App| app.masks[0].as_ref().unwrap().pixels.iter().filter(|&&p| p != 0).count();
        assert_eq!(count(&app), 0);
        // A miss offers the next move and leaves the mask alone.
        let len = app.masks[0].as_ref().unwrap().pixels.len();
        let duration = app.videos[0].info.duration;
        app.detect.range = Some(crate::watermark::Range { start: 0., end: duration * 0.5 });
        app.apply_watermark(crate::watermark::Proposal { pixels: vec![0; len], samples: 1, evidence: None, barely_changes: true }, None);
        // Nothing found is a message, and the setup stays open for another try.
        assert!(app.detect.result.is_none());
        assert!(app.detect.miss.as_ref().is_some_and(|why| why.contains("barely changes") && why.contains("more frames") && why.contains("entire clip")));
        assert!(app.mask_panel_controls().iter().any(|c| matches!(c.action, Action::DetectRange(1))), "settings stay live");
        assert!(app.mask_panel_controls().iter().any(|c| matches!(c.action, Action::DetectRun) && c.label == "Detect"));
        app.activate(Action::DetectRange(1));
        assert!(app.detect.miss.is_none(), "a changed setting clears the message");
        // A hit is held as a proposal until it is added.
        let mut found = vec![0; len]; found[..500].fill(255);
        app.apply_watermark(crate::watermark::Proposal { pixels: found, samples: 64, evidence: None, barely_changes: false }, None);
        app.activate(Action::DetectOffset(-1));
        assert!(matches!(app.detect.result, Some(Detection::Proposal(DetectionReview { added: 500, .. }))));
        assert_eq!(count(&app), 0, "nothing joins the mask before Add to mask");
        let frame = app.tick(0., (1280., 800.), 1.);
        assert!(frame.items.iter().any(|i| matches!(i, Item::Mask { style, .. } if *style == 3.)));
        app.key(Key::Enter);
        assert_eq!(count(&app), 500);
        assert!(app.editor.is_some() && !app.detect.panel, "back at the brush, still editing");
        app.activate(Action::UndoMask);
        assert_eq!(count(&app), 0, "one undo removes the detection");
        // Esc drops a proposal first; with nothing pending it leaves, as in Manual.
        app.activate(Action::Autodetect);
        app.apply_watermark(crate::watermark::Proposal { pixels: { let mut p = vec![0; len]; p[..10].fill(255); p }, samples: 64, evidence: None, barely_changes: false }, None);
        app.key(Key::Escape);
        assert!(app.editor.is_some() && app.detect.panel && app.detect.result.is_none());
        app.key(Key::Escape);
        assert!(app.editor.is_none());
    }

    #[test]
    fn mask_panel_switches_modes_and_keeps_its_controls_in_the_column() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        app.tick(0., (1280., 800.), 1.);
        let side = app.processors.side_rect(app.vp);
        let column = |app: &App| app.mask_panel_controls();
        for auto in [false, true] {
            app.activate(Action::MaskMode(auto));
            assert_eq!(app.detect.panel, auto);
            let controls = column(&app);
            for (i, a) in controls.iter().enumerate() {
                assert!(a.r.x >= side.x && a.r.x + a.r.w <= side.x + side.w + 0.5 && a.r.y >= side.y, "{} stays in the column", a.label);
                for b in &controls[i + 1..] {
                    // The picker's halves share their 1px edge.
                    let apart = a.r.x + a.r.w <= b.r.x + 1. || b.r.x + b.r.w <= a.r.x + 1. || a.r.y + a.r.h <= b.r.y || b.r.y + b.r.h <= a.r.y;
                    assert!(apart, "{} and {} overlap", a.label, b.label);
                }
            }
            assert!(controls.iter().any(|c| matches!(c.action, Action::MaskMode(m) if m == auto) && c.selected));
        }
        // Automatic: the switch, the two ranges and Detect, all a click away.
        let find = |app: &App, f: fn(&Action) -> bool| column(app).into_iter().find(|c| f(&c.action)).unwrap();
        let constrain = find(&app, |a| matches!(a, Action::DetectWhere(true)));
        app.mouse_down(constrain.r.x + 4., constrain.r.y + 4.); app.mouse_up();
        assert!(app.detect.area.is_some());
        let near = find(&app, |a| matches!(a, Action::DetectRange(0)));
        app.mouse_down(near.r.x + near.r.w / 2., near.r.y + near.r.h / 2.); app.mouse_up();
        assert_eq!(app.detect.range, Some(crate::watermark::Range::near(app.t, app.videos[0].info.duration)));
        let detect = find(&app, |a| matches!(a, Action::DetectRun));
        assert_eq!(detect.label, "Detect");
        // The frames slider sits in the column and reaches All at its end.
        let frames = app.detection_samples_track();
        assert!(frames.x >= side.x && frames.y + frames.h <= detect.r.y);
        app.mouse_down(frames.x + frames.w, frames.y + frames.h / 2.); app.mouse_up();
        assert_eq!(app.detection_sample_count(), None);
        // Manual: the brush slider and a preset.
        let manual = find(&app, |a| matches!(a, Action::MaskMode(false)));
        app.mouse_down(manual.r.x + 4., manual.r.y + 4.); app.mouse_up();
        assert!(!app.detect.panel);
        let track = app.brush_slider();
        app.mouse_down(track.x, track.y + track.h / 2.); app.mouse_up();
        assert_eq!(app.mask_page.brush_diameter, 4.);
        let preset = find(&app, |a| matches!(a, Action::BrushPreset(64)));
        app.mouse_down(preset.r.x + 4., preset.r.y + 4.); app.mouse_up();
        assert_eq!(app.mask_page.brush_diameter, 64.);
        assert!(app.tick(0., (1280., 800.), 1.).items.iter().any(|i| matches!(i, Item::Label(t) if t.string == "Brush Size")));
    }

    #[test]
    fn mask_editor_opens_on_automatic_with_the_sidecar_mask() {
        let clip = test_clip().expect("video test fixture");
        let dir = std::env::temp_dir().join(format!("abner_sidecar_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("clip.mp4");
        std::fs::copy(&clip, &video).unwrap();
        let mut app = mk_app(&video, 1);
        let (w, h) = (app.videos[0].info.width, app.videos[0].info.height);
        let mut pixels = vec![0u8; (w * h) as usize]; pixels[..64].fill(255);
        mask::save(&mask::output_path(&video), w, h, &pixels).unwrap();
        app.activate(Action::Tool(WorkspacePage::Process));
        app.tick(0., (1280., 800.), 1.);
        app.begin_editor(false, Some(("test.processor".into(), "mask".into())));
        assert!(app.detect.panel, "the Process page's mask editor opens on Automatic");
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, pixels, "the sidecar is the starting mask");
        assert!(!app.mask_dirty(), "a loaded sidecar is not an unapplied edit");
        assert!(!app.embedded_editor_controls().iter().any(|c| matches!(c.action, Action::Autodetect)), "no Autodetect on the bar");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stage that needs a mask starts from the source's `<name>.mask.png`
    /// as soon as it is in the strip: ticked, no editor visit needed. Once
    /// offered, a cleared mask stays clear.
    #[test]
    fn a_mask_sidecar_binds_when_the_stage_is_added() {
        let clip = test_clip().expect("video test fixture");
        let dir = std::env::temp_dir().join(format!("abner_sidecar_bind_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("clip.mp4");
        std::fs::copy(&clip, &video).unwrap();
        let mut app = mk_app(&video, 1);
        let (w, h) = (app.videos[0].info.width, app.videos[0].info.height);
        let mut pixels = vec![0u8; (w * h) as usize]; pixels[..64].fill(255);
        mask::save(&mask::output_path(&video), w, h, &pixels).unwrap();
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        app.tick(0., (1280., 800.), 1.);
        let b = app.processors.binding("test.processor", "input").expect("the sidecar is bound on load");
        assert_eq!(*b.mask.unwrap(), pixels);
        assert_eq!(b.dimensions, [w as usize, h as usize]);
        assert!(crate::processor_gui::has_mask(&app.processors.binding("test.processor", "input").unwrap()));
        let mut cleared = app.processors.binding("test.processor", "input").unwrap();
        cleared.mask = None;
        app.processors.set_binding("test.processor".into(), "input".into(), cleared);
        app.tick(0., (1280., 800.), 1.);
        assert!(app.processors.binding("test.processor", "input").unwrap().mask.is_none(), "offered once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TestProcessor;
    impl abner_processor_api::Factory for TestProcessor {
        fn descriptor(&self) -> abner_processor_api::Descriptor {
            abner_processor_api::Descriptor {
                id: "test.processor".into(),
                name: "Test processor".into(),
                settings_schema: serde_json::json!({}),
                presets: vec![],
            }
        }
        fn spatial_inputs(&self) -> Vec<abner_processor_api::SpatialInputDescriptor> {
            vec![abner_processor_api::SpatialInputDescriptor {
                key: "input".into(), title: "Mask".into(),
                kind: abner_processor_api::SpatialInputKind::Mask, required: true,
            }]
        }
        fn create(&self, _: usize, _: usize, _: &serde_json::Value) -> Result<Box<dyn abner_processor_api::Session>, String> {
            unreachable!("editing a spatial input does not render")
        }
    }

    /// File > Restore Original Pipeline… on the app's side: the chain, its
    /// masks, the kept range and the output settings come back, a processor
    /// this build lacks is named, and Save Pipeline… reads the same state out.
    #[test]
    fn a_restored_pipeline_sets_chain_timeline_and_output() {
        use crate::encode_recovery::{Export, Operation, Recipe};
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        let mut inputs = crate::spatial::JobInputs::default();
        inputs.bindings.entry("test.processor".into()).or_default().insert("input".into(), abner_processor_api::SpatialBinding {
            dimensions: [4, 1], crop: None, mask: Some(std::sync::Arc::new(vec![0, 255, 255, 0])), revision: 1,
        });
        let export = Export {
            keeps: vec![(1., 3.)], chapters: None, inputs,
            chain: vec![("test.processor".into(), serde_json::json!({"k": 1})), ("gone.processor".into(), serde_json::json!({}))],
            container: crate::export_page::Container::Mov, prores: true, lossless: false, bitrate_mbps: 12, crop: None,
        };
        let recipe = Recipe::new(&clip, &clip.with_extension("out.mov"), Operation::Export(export)).unwrap();
        let doc = crate::pipeline::Document::for_recipe(&recipe, Some(&app.videos[0].info), None).unwrap();
        let doc = crate::pipeline::Document::from_json(doc.to_json().as_bytes()).unwrap();
        let notes = app.apply_pipeline(0, &doc);
        assert!(notes.iter().any(|n| n.contains("gone.processor")), "{notes:?}");
        assert_eq!(app.processors.export_setup().1, vec![("test.processor".to_owned(), serde_json::json!({"k": 1}))]);
        assert_eq!(app.processors.binding("test.processor", "input").unwrap().mask.unwrap().as_slice(), [0, 255, 255, 0]);
        assert_eq!(app.cut.as_ref().unwrap().keeps(), vec![(1., 3.)]);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process);
        let again = app.current_recipe().unwrap();
        let Operation::Export(e) = again.operation else { panic!() };
        assert_eq!(e.keeps, vec![(1., 3.)]);
        assert_eq!((e.container, e.prores, e.lossless, e.bitrate_mbps), (crate::export_page::Container::Mov, true, false, 12));
        assert_eq!(e.chain.len(), 1);
    }

    #[test]
    fn segments_pane_marks_only_the_applied_crop() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        app.set_cut_mode(true);
        app.cut_tab = 3;
        app.cut.as_mut().unwrap().split(2.);
        let rows = app.cut_detail_rows();
        assert_eq!(rows.len(), 2);
        let row = rows[1].0;
        app.mouse_down(row.x + 4., row.y + 4.);
        app.begin_editor(true, None);
        app.crop = Some(Crop { x: 0., y: 0., w: 120., h: 80. });
        app.finish_editor(true);
        let mut items = Vec::new();
        app.build_cut_hud(&mut items, app.vp);
        for (index, (r, ..)) in rows.iter().enumerate() {
            let icon = figleaf::Rect::new(r.x + r.w - 24., r.y + (r.h - 13.) / 2., 14., 13.);
            assert_eq!(items.iter().any(|i| matches!(i, Item::Shape(s) if s.rect == icon)), index == 1);
        }
        let saved = app.cut.as_ref().unwrap().crop_at(rows[1].1).unwrap();
        for with_pipeline in [false, true] {
            if with_pipeline {
                app.cut.as_mut().unwrap().set_pipeline(crate::spatial::ClipPipeline { start: rows[1].1, end: rows[1].2,
                    stages: vec![("test.processor".into(), serde_json::json!({}))], presets: Default::default() });
            }
            app.mouse_down(rows[0].0.x + 4., rows[0].0.y + 4.);
            let mut items = Vec::new();
            app.build_cut_hud(&mut items, app.vp);
            let icon = items.iter().find_map(|i| match i {
                Item::Shape(s) if s.rect.w == 14. && s.rect.h == 13. && contains(row, s.rect.x, s.rect.y) => Some(s.rect),
                _ => None,
            }).unwrap();
            app.mouse_down(icon.x + 7., icon.y + 6.);
            assert_eq!(app.crop, Some(saved));
            assert_eq!(app.t, rows[1].1);
            let edited = Crop { x: 12., ..saved };
            app.crop = Some(edited);
            app.finish_editor(with_pipeline);
            let cut = app.cut.as_ref().unwrap();
            assert_eq!(cut.crop_at(rows[1].1), Some(if with_pipeline { edited } else { saved }));
            assert!(cut.crop_at(rows[0].1).is_none());
        }
    }

    #[test]
    fn timeline_pipeline_dialog_edits_only_the_selected_segment() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.set_cut_mode(true);
        app.cut.as_mut().unwrap().split(2.);
        let segment = app.cut.as_ref().unwrap().segments().pop().unwrap();
        app.cut_picks = vec![(segment.start, segment.end, false)];
        let button = app.controls().into_iter().find(|c| matches!(c.action, Action::OpenPipeline)).unwrap().r;
        app.mouse_down(button.x + 5., button.y + 5.);
        assert!(app.segment_dialog.is_some() && app.cut_mode && !app.processors.open);
        app.key(Key::Space);
        app.key(Key::Enter);
        assert!(app.segment_dialog.is_none());
        let cut = app.cut.as_ref().unwrap();
        assert!(cut.pipeline_at(0.).is_empty());
        assert_eq!(cut.pipeline_at(segment.start)[0].0, "test.processor");
        assert!(app.processors.export_setup().1.is_empty());
        app.cut_tab = 3;
        app.cut_picks = vec![(0., segment.start, false)];
        let rows = app.cut_detail_rows();
        let mut items = Vec::new();
        app.build_cut_hud(&mut items, app.vp);
        let icons: Vec<_> = items.iter().filter_map(|item| match item {
            Item::FrameIcon { x, y, index: crate::render::PROCESSOR_GLYPH } => Some((*x, *y)),
            _ => None,
        }).collect();
        assert_eq!(icons.len(), 1);
        let (x, y) = icons[0];
        assert!(contains(rows[1].0, x, y));
        let before = app.t;
        app.mouse_down(x + 8., y + 8.);
        let dialog = app.segment_dialog.as_ref().unwrap();
        assert_eq!((dialog.start, dialog.end), (segment.start, segment.end));
        assert_eq!(app.t, before);
        app.key(Key::Space);
        app.key(Key::Escape);
        assert_eq!(app.cut.as_ref().unwrap().pipeline_at(segment.start).len(), 1);
        app.cut.as_mut().unwrap().undo();
        assert!(!app.cut.as_ref().unwrap().has_segment_pipelines());
    }

    #[test]
    fn autodetect_sensitivity_reveals_weak_candidates_and_applies_the_live_preview() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        app.begin_editor(false, Some(("test.processor".into(), "input".into())));
        app.activate(Action::MaskMode(true));

        let mask = app.masks[0].as_ref().unwrap();
        let stride = mask.width as usize;
        let at = |x, y| y * stride + x;
        let region = [10, 10, 16, 16];
        let mut opacity = vec![0.; 16 * 16];
        let mut confidence = vec![0.; 16 * 16];
        for y in 2..8 {
            opacity[y * 16 + 2..y * 16 + 8].fill(0.70);
            confidence[y * 16 + 2..y * 16 + 8].fill(0.20);
        }
        opacity[15] = 1.;
        confidence[15] = 1.;
        let evidence = crate::watermark::Evidence::from_scores(region, opacity, confidence);
        let (mut task, send, _) = crate::watermark::Task::test_pending(
            app.videos[0].spatial_id, mask.id, mask.revision,
        );
        task.region = Some(region);
        app.detect.watermark_task = Some(task);
        send.send(Ok(crate::watermark::Proposal {
            pixels: vec![0; mask.pixels.len()], samples: 64, evidence: Some(evidence), barely_changes: false,
        })).unwrap();
        app.poll_watermark();
        assert!(app.mask_page.status.contains("Weak candidates"));
        assert!(app.control_dead(&Action::DetectAccept));
        // The review must remain usable with the source file unavailable.
        app.videos[0].info.path = PathBuf::from("unavailable-during-autodetect-review");

        let vp = (1280., 800.);
        let preview = |app: &mut App| {
            app.tick(0., vp, 1.).items.into_iter().find_map(|item| match item {
                Item::Mask { id, revision, pixels, style: 3., .. } => Some((id, revision, pixels)),
                _ => None,
            }).unwrap()
        };
        let (id, revision, initial) = preview(&mut app);
        assert!(initial.iter().all(|&pixel| pixel == 0));
        let controls = app.embedded_editor_controls();
        let track = app.autodetect_sensitivity_track(&controls).unwrap();
        let bar = app.processors.tool_bar(PageViewport::new(vp, true)).content();
        let shrink = controls.iter().find(|c| matches!(c.action, Action::DetectOffset(-1))).unwrap();
        assert!(track.x >= bar.x && track.x + track.w < shrink.r.x);

        app.mouse_down(track.x + track.w * 0.5, track.y + 2.);
        assert!(app.detect.sensitivity_drag);
        app.cursor_moved(track.x + track.w + 10., track.y + 2.);
        let (new_id, new_revision, adjusted) = preview(&mut app);
        assert_eq!(new_id, id);
        assert_ne!(new_revision, revision);
        assert_eq!(adjusted.iter().filter(|&&p| p == DETECT_PREVIEW_PIXEL).count(), 64);
        assert_eq!(adjusted[at(11, 11)], DETECT_PREVIEW_PIXEL, "offset applies after thresholding");
        assert_eq!(adjusted[at(25, 10)], 0, "the tiny island is filtered before grow");
        assert!(app.detect.watermark_task.is_none());
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|&p| p == 0));

        app.cursor_moved(track.x, track.y + 2.);
        assert!(preview(&mut app).2.iter().all(|&p| p == 0));
        app.cursor_moved(track.x + track.w, track.y + 2.);
        app.mouse_up();
        assert!(!app.detect.sensitivity_drag);
        assert_eq!(*preview(&mut app).2, *adjusted);

        let add = app.embedded_editor_controls().into_iter()
            .find(|c| matches!(c.action, Action::DetectAccept)).unwrap().r;
        app.mouse_down(add.x + add.w / 2., add.y + add.h / 2.);
        let committed = &app.masks[0].as_ref().unwrap().pixels;
        assert!(committed.iter().zip(adjusted.iter()).all(|(&p, &shown)| {
            p == if shown == DETECT_PREVIEW_PIXEL { 255 } else { 0 }
        }));
        assert!(app.detect.watermark_task.is_none());
        assert_eq!(app.mask_page.undo.len(), 1);
    }

    #[test]
    fn autodetect_review_offsets_the_preview_and_applies_only_its_orange_pixels() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        app.begin_editor(false, Some(("test.processor".into(), "input".into())));
        app.activate(Action::MaskMode(true));

        let mask = app.masks[0].as_mut().unwrap();
        let stride = mask.width as usize;
        let at = |x, y| y * stride + x;
        std::sync::Arc::make_mut(&mut mask.pixels)[at(10, 11)] = 255;
        std::sync::Arc::make_mut(&mut mask.pixels)[at(20, 20)] = DETECT_PREVIEW_PIXEL;
        let before = mask.pixels.clone();
        let mut original = vec![0; before.len()];
        for y in 11..14 {
            original[at(10, y)..at(13, y)].fill(255);
        }
        let (mut task, send, _) = crate::watermark::Task::test_pending(
            app.videos[0].spatial_id, mask.id, mask.revision,
        );
        task.region = Some([10, 10, 8, 8]);
        app.detect.watermark_task = Some(task);
        send.send(Ok(crate::watermark::Proposal { pixels: original, samples: 64, evidence: None, barely_changes: false })).unwrap();
        app.poll_watermark();

        let vp = (720., 480.);
        let click = |app: &mut App, predicate: fn(Action) -> bool| {
            let c = app.embedded_editor_controls().into_iter().find(|c| predicate(c.action)).unwrap();
            let r = c.r;
            // The edge offset and Apply are the bar's.
            let within = app.processors.tool_bar(app.page_viewport()).content();
            assert!(r.x >= within.x && r.x + r.w <= within.x + within.w, "{} is placed", c.label);
            app.mouse_down(r.x + r.w / 2., r.y + r.h / 2.);
            app.mouse_up();
        };
        let preview = |app: &mut App| {
            app.tick(0., vp, 1.).items.into_iter().find_map(|item| match item {
                Item::Mask { id, revision, pixels, style: 3., .. } => Some((id, revision, pixels)),
                _ => None,
            }).unwrap()
        };
        let (id, revision, pixels) = preview(&mut app);
        // At the narrowest window the review's bar still overlaps nothing.
        let bar = app.processors.tool_bar(app.page_viewport()).content();
        let on_bar: Vec<_> = app.embedded_editor_controls().into_iter().filter(|c| contains(bar, c.r.x, c.r.y)).collect();
        assert!(on_bar.iter().any(|c| matches!(c.action, Action::UndoMask)) && on_bar.iter().any(|c| matches!(c.action, Action::DetectAccept)));
        for (i, a) in on_bar.iter().enumerate() {
            assert!(a.r.x + a.r.w <= bar.x + bar.w + 0.5, "{} fits", a.label);
            for b in &on_bar[i + 1..] {
                assert!(a.r.x + a.r.w <= b.r.x || b.r.x + b.r.w <= a.r.x, "{} and {} overlap", a.label, b.label);
            }
        }
        assert_eq!(pixels[at(13, 10)], DETECT_PREVIEW_PIXEL, "the default grows one pixel");
        assert_eq!(pixels[at(9, 12)], 0, "growth stays inside the worker's search area");
        assert_eq!(pixels[at(10, 11)], 255, "existing paint stays blue");

        click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        let (grown_id, grown_revision, grown) = preview(&mut app);
        assert_eq!(grown_id, id);
        assert_ne!(grown_revision, revision, "the renderer must upload the changed preview");
        assert_eq!(grown[at(14, 12)], DETECT_PREVIEW_PIXEL);
        assert_eq!(grown[at(9, 12)], 0);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, *before);

        for _ in 0..6 {
            click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        }
        assert!(app.control_dead(&Action::DetectOffset(1)));
        for _ in 0..10 {
            click(&mut app, |action| matches!(action, Action::DetectOffset(-1)));
        }
        let (_, _, empty) = preview(&mut app);
        assert!(empty.iter().zip(before.iter()).all(|(&shown, &old)| shown == if old == 0 { 0 } else { 255 }));
        assert!(app.control_dead(&Action::DetectOffset(-1)));
        assert!(app.control_dead(&Action::DetectAccept));
        app.key(Key::Enter);
        assert!(app.detect.result.is_some());
        assert!(!app.can_undo_mask());

        click(&mut app, |action| matches!(action, Action::DetectOffset(1)));
        let (_, _, shrunk) = preview(&mut app);
        assert_eq!(shrunk[at(11, 12)], DETECT_PREVIEW_PIXEL);
        assert_eq!(shrunk[at(12, 12)], 0);
        click(&mut app, |action| matches!(action, Action::DetectAccept));
        let committed = app.masks[0].as_ref().unwrap().pixels.clone();
        for (&actual, (&old, &shown)) in committed.iter().zip(before.iter().zip(shrunk.iter())) {
            assert_eq!(actual, if shown == DETECT_PREVIEW_PIXEL { 255 } else { old });
        }
        assert_eq!(app.mask_page.undo.len(), 1);
        app.key(Key::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels, *before);
    }

    #[test]
    fn repeated_processor_component_click_closes_its_editor() {
        let clip = test_clip().expect("video test fixture");
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.activate(Action::Tool(WorkspacePage::Process));
        app.open_processor_picker();
        app.key(Key::Space); // check the processor
        app.key(Key::Enter);
        let frame = app.tick(0., (1280.,800.), 1.);
        let warnings: Vec<_> = frame.items.iter().filter_map(|item| match item {
            Item::FrameIcon{x,y,index:14} => Some((*x+8.,*y+8.)), _ => None,
        }).collect();
        assert_eq!(warnings.len(),2,"chain and required mask both warn");
        app.mouse_down(warnings[1].0,warnings[1].1);
        assert!(app.mask_mode,"clicking the required mask opens its editor");
        app.key(Key::Escape);
        app.mouse_down(warnings[0].0,warnings[0].1);
        assert!(app.mask_mode,"clicking the chain warning opens its editor");
        app.activate(Action::MaskMode(false));
        // An empty mask is no mask: Enter (Save) does nothing until something is painted.
        app.key(Key::Enter);
        assert!(app.mask_mode, "nothing painted, nothing saved");
        let canvas = app.canvas();
        app.mouse_down(canvas.x + canvas.w / 2., canvas.y + canvas.h / 2.); app.mouse_up();
        app.key(Key::Enter);
        let frame = app.tick(0., (1280.,800.), 1.);
        assert!(!frame.items.iter().any(|item|matches!(item,Item::FrameIcon{index:14,..})),"applying a mask clears both warnings");
        assert_eq!(frame.items.iter().filter(|item|matches!(item,Item::FrameIcon{index:15,..})).count(),2,"both places tick once the mask is applied");
        let id = app.processors.focused_id().unwrap().to_owned();
        for crop in [false, true] {
            for open in [true, false] {
                app.processors.editor_request = Some((id.clone(), "input".into(), crop));
                app.apply_processor_transport();
                assert_eq!(app.editor.is_some(), open);
                assert_eq!(app.mask_mode, open);
                assert_eq!(app.crop.is_some(), open && crop);
                assert!(app.processors.open);
            }
        }
        // The Process page's keys: M paints the focused stage's mask (not the
        // source's), D opens the same editor with Autodetect up.
        app.key(Key::Char('d'));
        assert!(app.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..})) && app.detect.panel);
        app.key(Key::Escape);
        assert!(app.editor.is_none(), "with nothing pending, Esc in Automatic leaves");
        app.key(Key::Char('m'));
        assert!(app.editor.as_ref().is_some_and(|e|matches!(e.owner,crate::spatial::Owner::Plugin{..})) && !app.detect.panel);
        app.key(Key::Escape);
        assert!(app.editor.is_none() && app.processors.open);
    }

    #[test]
    fn watermark_search_area_toggle_resize_and_detection_bounds() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);
        assert!(app.detection_search_region().is_none());
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            assert!(app.controls().iter().any(|c|matches!(c.action,Action::Autodetect)));
        }
        app.activate(Action::DetectionArea);
        let original=app.full_crop();let r=app.crop_rect(original);
        let before=app.masks[0].as_ref().unwrap().pixels.clone();
        app.crop_grab(r.x+r.w,r.y+r.h);
        app.crop_drag_to(r.x+r.w*0.5,r.y+r.h*0.5);
        app.mouse_up();
        let region=app.detection_search_region().unwrap();
        assert!(region[2]<original.w as usize && region[3]<original.h as usize);
        assert!(app.crop.is_none() && app.videos[0].input_crop.is_none());
        assert_eq!(*before,*app.masks[0].as_ref().unwrap().pixels);
        app.cursor_inside=true;app.cursor=(r.x+r.w*0.25,r.y+r.h*0.25);
        assert!(!app.brush_cursor_visible());
        app.activate(Action::DetectionArea);
        assert!(app.active_marquee().is_none());
        assert_eq!(app.detection_search_region(),Some(region));
        assert!(app.brush_cursor_visible());
        app.activate(Action::DetectionArea);
        assert_eq!(app.detection_search_region(),Some(region));
        app.finish_editor(false);
        assert!(app.detect.area.is_none() && !app.detect.area_visible);
    }

    #[test]
    fn watermark_from_timeline_applies_to_the_source_mask() {
        let clip=test_clip().expect("video test fixture");let mut app=mk_app(&clip,1);
        app.set_cut_mode(true);app.begin_editor(false,None);
        assert!(matches!(app.editor.as_ref().unwrap().owner,crate::spatial::Owner::Source));
        let mut pixels=vec![0;app.masks[0].as_ref().unwrap().pixels.len()];pixels[500]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels,samples:16, evidence: None, barely_changes: false}, None);
        app.finish_editor(true);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[500],255);
        assert!(app.cut_mode,"returns to the timeline after applying the source mask");
    }

    #[test]
    fn watermark_controls_fit_small_windows_and_results_are_undoable() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);
        app.begin_editor(false,None);
        for width in [720.,900.,1280.] {
            app.vp=(width,800.);
            let controls=app.controls();
            let detect=controls.iter().find(|c|matches!(c.action,Action::Autodetect)).unwrap();
            assert!(detect.r.x>=app.workspace().rail);
            let reset=controls.iter().find(|c|matches!(c.action,Action::ResetEdit)).unwrap();
            assert!(detect.r.x+detect.r.w<=reset.r.x);
        }
        let mask=app.masks[0].as_mut().unwrap();
        mask.paint((10.,10.),(10.,10.),3.);
        let before=mask.pixels.clone();
        let mut proposal=vec![0;before.len()];proposal[500]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal.clone(),samples:16, evidence: None, barely_changes: false}, None);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[500],255);
        assert!(before.iter().zip(app.masks[0].as_ref().unwrap().pixels.iter()).all(|(&a,&b)|a==0||b==255));
        app.key(Key::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*before);
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal,samples:16, evidence: None, barely_changes: false}, None);
        app.finish_editor(false);
        assert!(app.masks[0].is_none(),"cancel restores pre-editor state");
    }

    #[test]
    fn mask_strokes_and_detections_undo_and_redo_from_the_button_bar() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        assert!(app.controls().iter().any(|c|matches!(c.action,Action::RedoMask)));
        assert!(!app.can_undo_mask()&&!app.can_redo_mask());
        let empty=app.masks[0].as_ref().unwrap().pixels.clone();
        let r=app.content_rect(0);
        app.cursor_inside=true;app.cursor_moved(r.x+r.w*0.5,r.y+r.h*0.5);
        app.mouse_down(r.x+r.w*0.5,r.y+r.h*0.5);app.cursor_moved(r.x+r.w*0.6,r.y+r.h*0.5);app.mouse_up();
        let stroke=app.masks[0].as_ref().unwrap().pixels.clone();
        assert_ne!(*stroke,*empty);assert_eq!(app.mask_page.undo.len(),1,"one step per stroke");
        let mut proposal=vec![0;stroke.len()];proposal[0]=255;
        app.apply_watermark(crate::watermark::Proposal{pixels:proposal,samples:16, evidence: None, barely_changes: false}, None);
        let detected=app.masks[0].as_ref().unwrap().pixels.clone();
        app.activate(Action::UndoMask);assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*stroke);
        assert!(app.edit_history().undo);
        app.menu(crate::open::MenuAction::Undo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*empty);
        assert!(!app.can_undo_mask());
        assert!(!app.edit_history().undo && app.edit_history().redo);
        app.activate(Action::RedoMask);
        app.menu(crate::open::MenuAction::Redo);
        assert!(!app.edit_history().redo);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*detected);
        app.activate(Action::UndoMask);
        app.mouse_down(r.x+r.w*0.2,r.y+r.h*0.2);app.mouse_up();
        assert!(!app.can_redo_mask(),"a new edit drops the redo steps");
    }

    #[test]
    fn search_area_is_outlined_and_the_rest_dimmed_only_while_detecting() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        app.activate(Action::DetectionArea);app.activate(Action::DetectionArea);
        let dims=|app:&App|{let mut items=Vec::new();app.build_mask_layer(&mut items);
            items.iter().filter(|i|matches!(i,Item::Rect(r) if r.color==SEARCH_DIM)).count()};
        assert_eq!(dims(&app),0);
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_sender,_)=crate::watermark::Task::test_pending(app.videos[0].spatial_id,mask.id,mask.revision);
        app.detect.watermark_task=Some(task);
        let mut items=Vec::new();app.build_mask_layer(&mut items);
        assert!(items.iter().any(|i|matches!(i,Item::Mask{..})),"the mask stays drawn");
        assert!(items.iter().any(|i|matches!(i,Item::Rect(r) if r.color==CROP_LINE)),"dashed outline");
        app.detect.area=None;assert_eq!(dims(&app),0,"no area, nothing to outline");
    }

    #[test]
    fn watermark_stale_results_cannot_overwrite_paint_reset_or_closed_sessions() {
        let clip=test_clip().expect("video test fixture");
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        let source=app.videos[0].spatial_id;
        let mask=app.masks[0].as_ref().unwrap();
        let (task,sender,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.detect.watermark_task=Some(task);
        let mask=app.masks[0].as_mut().unwrap();mask.paint((10.,10.),(10.,10.),3.);
        let painted=mask.pixels.clone();
        sender.send(Ok(crate::watermark::Proposal{pixels:vec![255;painted.len()],samples:16, evidence: None, barely_changes: false})).unwrap();
        app.poll_watermark();assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*painted);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.detect.watermark_task=Some(task);app.activate(Action::ResetEdit);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        let mask=app.masks[0].as_ref().unwrap();
        let (task,_,cancel)=crate::watermark::Task::test_pending(source,mask.id,mask.revision);
        app.detect.watermark_task=Some(task);app.finish_editor(false);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(app.detect.watermark_task.is_none());
    }

    #[test]
    fn watermark_button_runs_native_decode_and_applies_an_editable_draft() {
        use std::io::Write;
        let dir=std::env::temp_dir().join(format!("abner-watermark-{}",std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip=dir.join("overlay.mp4");
        let mut encoder=Command::new("ffmpeg").args(["-v","error","-y","-f","rawvideo","-pix_fmt","rgb24","-s","160x96","-r","4","-i","pipe:0","-c:v","libx264","-crf","10","-pix_fmt","yuv420p"])
            .arg(&clip).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut state=17u32;let mut input=encoder.stdin.take().unwrap();
        for _ in 0..80 {let mut frame=Vec::new();for y in 0..96 {for x in 0..160 {
            for _ in 0..3 {state=state.wrapping_mul(1664525).wrapping_add(1013904223);
                frame.push(if (110..140).contains(&x)&&(64..80).contains(&y){240}else{(state>>24) as u8});}
        }}input.write_all(&frame).unwrap();}
        drop(input);assert!(encoder.wait().unwrap().success());
        let mut app=mk_app(&clip,1);app.begin_editor(false,None);
        assert!(tick_until(&mut app,Duration::from_secs(10),|a|a.videos[0].delivered&&!a.videos[0].seeking));
        let before=app.t;
        let r=app.controls().into_iter().find(|c|matches!(c.action,Action::Autodetect)).unwrap().r;
        app.mouse_down(r.x+r.w/2.,r.y+r.h/2.);app.mouse_up();
        assert!(app.detect.panel);
        let r=app.detection_run();app.mouse_down(r.x+r.w/2.,r.y+r.h/2.);app.mouse_up();
        assert!(app.detect.watermark_task.is_some());
        assert!(tick_until(&mut app,Duration::from_secs(30),|a|a.detect.watermark_task.is_none()),"detection did not finish");
        assert!(app.can_undo_mask(),"{}",app.mask_page.status);
        assert_eq!(app.t,before,"background sampling must not move the playhead");
        let mask=app.masks[0].as_ref().unwrap();
        assert_eq!(mask.pixels[70*160+120],255);
        app.detect.samples=7;app.detect_watermark();
        assert!(tick_until(&mut app,Duration::from_secs(30),|a|a.detect.watermark_task.is_none()));
        assert!(!app.mask_page.status.contains("failed"),"{}",app.mask_page.status);
        app.finish_editor(true);assert_eq!(app.masks[0].as_ref().unwrap().pixels[70*160+120],255);
        assert!(!app.mask_mode);
    }

    #[test]
    fn source_edge_drag_resizes_cards_without_selecting_or_seeking() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.set_sources_width(280.0);
        app.tick(0.0, (1280.0, 1200.0), 2.0);
        let before = app.source_rail().card(0).row;
        let t = app.t;
        app.mouse_down(280.0, HEADER_H + 20.0);
        app.cursor_moved(200.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.workspace().rail, 200.0);
        let after = app.source_rail().card(0).row;
        assert!(after.w < before.w && after.h < before.h);
        assert_eq!((app.active, app.t), (0, t));
        for (w, h) in [(1920, 1080), (1080, 1920), (1920, 800)] {
            app.videos[0].info.width = w;
            app.videos[0].info.height = h;
            let thumb = app.source_rail().card(0).thumb;
            assert!((thumb.w / thumb.h - w as f32 / h as f32).abs() < 1e-5);
            assert!(thumb.h <= (app.workspace().panel - 32.0) * PORTRAIT_THUMB_MAX + 0.001, "a portrait preview stops at 4:3");
            let card = app.source_rail().card(0).bounds;
            assert!(card.x <= thumb.x - 4.0 && card.x + card.w >= thumb.x + thumb.w + 4.0, "the card contains the preview rim");
            assert!((card.x + card.w / 2.0 - thumb.x - thumb.w / 2.0).abs() < 0.001, "portrait previews stay centered in label-width cards");
            assert!(thumb.h + 69.0 <= app.workspace().list.h + 0.001);
        }
        app.mouse_down(200.0, HEADER_H + 20.0);
        app.cursor_moved(90.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.workspace().rail, RAIL_MIN_W);
    }

    #[test]
    fn dragging_past_the_narrowest_rail_collapses_it_and_the_focused_keycap_reopens_it() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        let vp = (1280.0, 1200.0);
        app.tick(0.0, vp, 2.0);
        app.mouse_down(SOURCES_DEFAULT_W, HEADER_H + 20.0);
        app.cursor_moved(40.0, HEADER_H + 20.0);
        assert!(!app.rail.visible, "past the snap point the rail folds");
        app.cursor_moved(150.0, HEADER_H + 20.0);
        assert!(app.rail.visible, "dragging back out reopens it");
        app.cursor_moved(-50.0, HEADER_H + 20.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S * 2.0, vp, 2.0);
        assert!(app.workspace().mini);
        // A different keycap just selects; the focused one reopens the rail
        // at the width the drag started from.
        let other = app.source_rail().mini_row(1);
        app.mouse_down(other.x + 4.0, other.y + 4.0);
        app.mouse_up();
        assert_eq!((app.active, app.rail.visible), (1, false));
        let focused = app.source_rail().mini_row(1);
        app.mouse_down(focused.x + 4.0, focused.y + 4.0);
        app.mouse_up();
        assert!(app.rail.visible);
        app.tick(RAIL_SLIDE_S * 2.0, vp, 2.0);
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
    }

    #[test]
    fn recent_tile_lift_eases_toward_the_hovered_slot_and_settles() {
        let mut row = super::RecentRow { hover: Some(1), ..Default::default() };
        assert!(row.animate(super::TILE_LIFT_S / 2.0));
        assert!((row.lift[1] - 0.5).abs() < 1e-4);
        assert_eq!(row.lift[0], 0.0);
        assert!(row.animate(super::TILE_LIFT_S));
        assert_eq!(row.lift[1], 1.0);
        // Settled: nothing moves, so the launch loop may go idle.
        assert!(!row.animate(super::TILE_LIFT_S));
        row.hover = None;
        assert!(row.animate(super::TILE_LIFT_S / 2.0));
        assert!((row.lift[1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn lifted_recent_tile_grows_about_its_centre_and_keeps_its_hit_rect() {
        let mut app = App::new(Vec::new(), &crate::config::Config::default());
        let clip = || super::RecentClip { info: None, rgba: Some(vec![0; 16]), failed: false };
        app.launch.recent.tiles = vec![super::RecentTile {
            paths: vec![PathBuf::from("/a.mp4"), PathBuf::from("/b.mp4")],
            clips: vec![clip(), clip()],
        }];
        let thumbs = |app: &mut App| {
            let mut items = Vec::new();
            app.launch.recent.hits.clear();
            app.push_recent_row(&mut items, 1280.0, 500.0, 900.0);
            items.into_iter().filter_map(|i| match i { Item::Thumb { r, slot, .. } => Some((slot, r)), _ => None }).collect::<Vec<_>>()
        };
        let rest = thumbs(&mut app);
        let hit = app.launch.recent.hits[0];
        app.launch.recent.hover = Some(0);
        app.launch.recent.lift = vec![1.0];
        let lifted = thumbs(&mut app);
        // Front frame (slot 0) and the card behind it (slot 1), both up.
        assert_eq!(rest.len(), 2);
        assert_eq!(lifted.len(), 2);
        let (r0, r1) = (rest[0].1, lifted[0].1);
        assert!(r1.w > r0.w && r1.h > r0.h);
        assert!(((r1.x + r1.w / 2.0) - (r0.x + r0.w / 2.0)).abs() < 0.01);
        assert!(((r1.y + r1.h / 2.0) - (r0.y + r0.h / 2.0)).abs() < 0.01);
        assert!((r1.w / r0.w - (1.0 + super::TILE_LIFT)).abs() < 0.02);
        let h = app.launch.recent.hits[0];
        assert_eq!((h.x, h.y, h.w, h.h), (hit.x, hit.y, hit.w, hit.h));
    }

    #[test]
    fn frame_detail_loads_real_images_and_selects_only_a_gop() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.playing = false;
        app.start_frame_detail(false);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.frame_detail() && !a.pending.frame_detail_boot));
        let cut = app.cut.as_ref().unwrap();
        assert!((cut.pps * cut.duration / cut.frames.len() as f64 - 160.0).abs() < 1e-4);
        let before = cut.pps;
        app.cut_action(CutAction::Zoom(true));
        assert_eq!(app.cut.as_ref().unwrap().pps, before, "maximum detail is a hard ceiling");
        assert!(tick_until(&mut app, Duration::from_secs(20), |a| a.frame_tiles().iter().all(|(i,_,_,k,_)| a.cut_thumb.slot_of(a.frame_thumb_key(*i,*k)).is_some())));
        assert!(app.cut_thumb.pending.len() <= 2);
        let tile = app.frame_tiles()[2].4;
        let expected = app.cut.as_ref().unwrap().gop_at(app.cut_time_at(tile.x+tile.w/2.0)).unwrap();
        app.mouse_down(tile.x+tile.w/2.0,tile.y+tile.h/2.0);app.mouse_up();
        assert!(app.timeline.gop);
        assert!((app.t-app.cut.as_ref().unwrap().frames[2]).abs()<1e-6,"clicking a card seeks that frame, not the next one");
        assert_eq!(app.cut_picks, vec![(expected.0,expected.1,false)]);
        assert!(expected.1 < app.cut.as_ref().unwrap().duration);
        app.key(Key::Backspace);
        assert!(app.cut.as_ref().unwrap().segments().iter().any(|s| s.cut && s.start==expected.0 && s.end==expected.1));
        app.cut_action(CutAction::Undo);
        // Deleting took the playhead, and the view, to the next kept clip:
        // come back to the frames whose decoded thumbnails are loaded.
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.frame_tiles().iter().any(|t| t.0 == 1)));
        let r=app.frame_mode_rects()[1];app.mouse_down(r.x+10.0,r.y+10.0);app.mouse_up();
        assert!(app.frame_changes);
        assert!(tick_until(&mut app, Duration::from_secs(20), |a| a.frame_tiles().iter().all(|(i,_,_,k,_)| a.cut_thumb.slot_of(a.frame_thumb_key(*i,*k)).is_some())));
        let decoded=app.cut_thumb.slot_of(-3).unwrap();
        let changes=app.cut_thumb.slot_of(-4).unwrap();
        assert_ne!(app.cut_thumb.cells[decoded].rgba,app.cut_thumb.cells[changes].rgba);
        for size in [(720.0,480.0),(1280.0,800.0)] {
            app.vp=size;
            let w=app.workspace();let lanes=app.cut_lanes();
            assert!(w.canvas.h>0.0 && w.transport.y>w.canvas.y);
            assert!((w.side.y+w.side.h-w.transport.y).abs()<0.01);
            assert!(lanes.keys.y+lanes.keys.h+39.0 <= w.timeline.y+w.timeline.h+0.01);
            let controls=app.controls();
            assert_eq!(controls.iter().filter(|c| matches!(c.action,Action::Cut(CutAction::FrameChanges(_)))).count(),2);
        }
    }


    #[test]
    fn encoding_regions_remain_visible_and_toolbar_fits() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        {
            let cut = app.cut.as_mut().unwrap();
            cut.snap = Snap::Frame; cut.split(cut.frames[10]); cut.pps = 1200.0;
        }
        let pending = app.cut.as_ref().unwrap().pending_gops().len();
        assert!(pending > 0);
        let video = app.cut_lanes().video;
        assert!(app.cut_encode_regions().iter().all(|(_,r)| r.y >= video.y + video.h));
        assert!(app.cut_thumb_rects().is_empty(), "frame cells replace the poster at close zoom");
        assert_eq!(app.cut.as_ref().unwrap().pending_gops().len(), pending);
        for width in [720.0, 900.0, 1280.0] {
            app.vp = (width, 800.0);
            let controls = app.controls();
            let all = controls.iter().find(|c| matches!(c.action, Action::Cut(CutAction::EncodeAll))).unwrap();
            assert!(all.r.x >= 0.0 && all.r.x + all.r.w <= width);
            let footer = app.cut_footer_render();
            assert!((all.r.x, all.r.y, all.r.w, all.r.h) == (footer.x, footer.y, footer.w, footer.h), "Render is a footer button");
            let export = controls.iter().find(|c| matches!(c.action, Action::Export)).unwrap().r;
            assert!(app.footer_fullscreen().x + app.footer_fullscreen().w <= width);
            assert!(export.y < all.r.y && export.x + export.w <= width);
            assert!(!app.cut_encode_regions().is_empty());
        }
    }

    #[test]
    fn frame_marker_detail_follows_zoom_and_key_flag() {
        let mut items = Vec::new();
        let r = RectPx { x: 0.0, y: 0.0, w: 9.0, h: 56.0 };
        draw_frame_marker(&mut items, r, 'B', false, 35);
        assert!(items.is_empty());
        for (width, labels) in [(10.0, 0), (31.0, 0), (32.0, 1), (79.0, 1), (80.0, 2)] {
            items.clear();
            draw_frame_marker(&mut items, RectPx { w: width, ..r }, 'B', false, 35);
            assert_eq!(items.iter().filter(|i| matches!(i, Item::Text(_))).count(), labels);
        }
        items.clear();
        draw_frame_marker(&mut items, RectPx { w: 112.0, ..r }, 'I', false, 0);
        let Item::Rect(i) = &items[0] else { panic!() };
        assert_eq!(i.border_color, hex_color(FRAME_I));
        items.clear();
        draw_frame_marker(&mut items, RectPx { w: 112.0, ..r }, 'I', true, 0);
        let Item::Rect(i) = &items[0] else { panic!() };
        assert_eq!(i.border_color, hex_color(FRAME_KEY));
    }

    use super::*;
    use crate::probe;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn pointer_down(app: &mut App, x: f32, y: f32) {
        let r = app.content_rect(app.active);
        let v = &app.videos[app.active];
        app.mouse_down(r.x + x * r.w / v.info.width as f32, r.y + y * r.h / v.info.height as f32);
    }
    fn pointer_move(app: &mut App, x: f32, y: f32) {
        let r = app.content_rect(app.active);
        let v = &app.videos[app.active];
        app.cursor_moved(r.x + x * r.w / v.info.width as f32, r.y + y * r.h / v.info.height as f32);
    }

    #[test]
    fn inspector_directory_has_pointer_and_opens_the_focused_path() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.vp = (1280.0, 800.0);
        app.key(Key::Char('m'));
        let inspector = app.workspace().inspector;
        let (x, y) = (inspector.x + 24.0, inspector.y + 195.0);
        app.cursor_moved(x, y);
        assert!(matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
        app.mouse_down(x, y);
        assert!(app.take_cmds().iter().any(|cmd| matches!(cmd,
            Cmd::OpenDirectory(path) if Some(path.as_path()) == clip.parent())));
        app.set_sources_visible(false);
        app.cursor_moved(x, y);
        assert!(!matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
    }

    #[test]
    fn native_workspace_selection_matches_header_for_every_transition() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for from in WorkspacePage::ORDER {
            for to in WorkspacePage::ORDER {
                app.select_workspace_mode(WorkspacePage::Sources);
                app.select_workspace_mode(from);
                app.select_workspace_mode(to);
                let expected = if from == WorkspacePage::Process && matches!(to, WorkspacePage::Mask | WorkspacePage::Crop) { from } else { to };
                assert_eq!(app.workspace_mode(), expected, "{from:?} -> {to:?}");
                let selected: Vec<_> = app.mode_selector().controls().into_iter()
                    .filter(|c| c.selected).collect();
                assert_eq!(selected.len(), 1);
                assert!(matches!(selected[0].action, Action::Tool(mode) if mode == expected));
            }
        }
        app.select_workspace_mode(WorkspacePage::Sources);
        app.key(Key::Char('m'));
        assert_eq!(app.workspace_mode(), WorkspacePage::Mask);
        app.key(Key::Escape);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources);
        assert_eq!(WorkspacePage::from_menu_tag(99), None);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources);
    }

    #[test]
    fn export_to_process_draws_one_preview_and_reclaims_hidden_sidebar_space() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280., 800.);
        app.tick(0., vp, 1.);
        for page in [WorkspacePage::Export, WorkspacePage::Process] {
            let tab = app.mode_selector().controls().into_iter()
                .find(|c| matches!(c.action, Action::Tool(n) if n == page)).unwrap();
            app.mouse_down(tab.r.x + 10., tab.r.y + 10.);
            app.mouse_up();
            assert_eq!(app.workspace_mode(), page);
            let open = app.canvas();
            let width = if matches!(page, WorkspacePage::Process | WorkspacePage::Export) { 280. } else { SOURCES_DEFAULT_W };
            assert_eq!(app.page_viewport().sidebar_width, width);
            for shown in [false, true] {
                let toggle = if shown { app.page_viewport().compact_button() } else { app.sidebar_toggle() };
                app.mouse_down(toggle.x + 8., toggle.y + 8.);
                app.mouse_up();
                app.tick(RAIL_SLIDE_S / 2., vp, 1.);
                let moving = app.page_viewport();
                assert!(moving.sidebar_width > RAIL_MINI_W && moving.sidebar_width < width);
                assert!(moving.panel_x < 0. && moving.panel_visible());
                assert_eq!(moving.panel_width, width);
                let frame = app.tick(0.25, vp, 1.);
                assert_eq!(app.page_viewport().sidebar_width, if shown { width } else { RAIL_MINI_W });
                let canvas = app.canvas();
                assert_eq!(canvas.w > open.w, !shown);
                if page == WorkspacePage::Export { continue; } // Export also draws a source thumbnail.
                let mut clip = None;
                let mut previews = 0;
                let mut thumbnails = 0;
                for item in frame.items {
                    match item {
                        Item::Clip(r) => clip = r,
                        Item::Video { a, r, .. } if r.w == 52. && r.h == 27. => {
                            assert_eq!(a, app.active);
                            thumbnails += 1;
                        }
                        Item::Video { a, .. } => {
                            assert_eq!(a, app.active);
                            let r = clip.expect("preview clipped to this page's canvas");
                            assert_eq!((r.x, r.w), (canvas.x, canvas.w));
                            assert!(r.y >= canvas.y && r.y + r.h < canvas.y + canvas.h, "room below the image for its format");
                            previews += 1;
                        }
                        _ => {}
                    }
                }
                assert_eq!(previews, 1);
                assert_eq!(thumbnails, usize::from(shown));
            }
        }
    }

    #[test]
    fn ctrl_shift_brackets_walk_the_header_tabs_without_wrapping() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::PrevMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Sources, "Sources is the first tab");
        app.key(Key::NextMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Timeline, "Timeline follows Sources");
        app.key(Key::NextMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process, "Process follows Timeline");
        app.key(Key::PrevMode);
        assert_eq!(app.workspace_mode(), WorkspacePage::Timeline);
        for _ in 0..6 { app.key(Key::NextMode); }
        assert_eq!(app.workspace_mode(), WorkspacePage::Export, "Export is the last tab");
    }

    #[test]
    fn process_crop_editor_fits_below_its_bar_and_can_zoom_out() {
        let Some(clip)=test_clip() else{return};let mut app=mk_app(&clip,1);
        app.select_workspace_mode(WorkspacePage::Process);
        // A window whose height limits the fit, as a portrait clip does.
        app.tick(0.,(1600.,700.),1.);
        app.start_crop(None);app.tick(0.,(1600.,700.),1.);
        assert!(app.processors.open&&app.crop.is_some());
        let top=app.content_rect(app.active).y;
        assert!(top>=HEADER_H+ButtonBar::HEIGHT,"the top handles clear the editor bar ({top})");
        app.cursor=(800.,400.);app.pinch(-0.5);
        assert!((app.zoom-CROP_ZOOM_OUT).abs()<1e-5,"the marquee may zoom out past fit");
        app.crop=None;app.zoom=1.;app.pinch(-0.5);
        assert_eq!(app.zoom,1.,"without it a pinch stops at fit");
    }

    #[test]
    fn temporary_editor_apply_cancel_and_ownership() {
        let Some(clip)=test_clip() else{return};let mut app=mk_app(&clip,2);
        assert_eq!(app.mode_selector().controls().len(),4);
        app.begin_editor(true,None);let crop=Crop{x:20.,y:10.,w:100.,h:100.};app.crop=Some(crop);
        app.finish_editor(false);assert!(app.videos[0].input_crop.is_none());
        app.begin_editor(true,None);app.crop=Some(crop);app.finish_editor(true);
        assert_eq!(app.videos[0].input_crop,Some(crop));assert!(app.videos[1].input_crop.is_none());
        // An upright MP4 carries the crop as metadata; a rotated one renders.
        assert_eq!(app.encode_status().0,"STREAM COPY");
        app.videos[0].info.rotation=Some(90.);assert_eq!(app.encode_status().0,"FULL RE-ENCODE");app.videos[0].info.rotation=None;
        app.set_cut_mode(true);assert_eq!(app.cut.as_ref().unwrap().crop_at(0.),Some(crop));
        app.activate(Action::Tool(WorkspacePage::Sources));app.begin_editor(true,None);app.crop=Some(Crop::full(320,180));app.finish_editor(true);
        assert!(app.videos[0].input_crop.is_none());assert_eq!(app.cut.as_ref().unwrap().crop_at(0.),Some(crop));
        app.begin_editor(false,None);app.masks[0].as_mut().unwrap().paint((10.,10.),(10.,10.),3.);app.finish_editor(true);
        let saved=app.masks[0].as_ref().unwrap().pixels.clone();
        app.begin_editor(false,None);app.masks[0].as_mut().unwrap().paint((80.,80.),(80.,80.),3.);
        app.select(1);assert_eq!(app.active,0);app.finish_editor(false);
        assert_eq!(*app.masks[0].as_ref().unwrap().pixels,*saved);
        assert_eq!(app.mode_selector().controls().len(),4);
    }

    #[test]
    fn workspace_controls_select_tools_and_never_paint_the_shell() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.vp = (1280.0, 1200.0);
        let click = |app: &mut App, action: fn(Action) -> bool| {
            let r = app.controls().into_iter().find(|c| action(c.action)).unwrap().r;
            app.mouse_down(r.x + r.w / 2.0, r.y + r.h / 2.0);
            app.mouse_up();
        };
        click(&mut app, |a| matches!(a, Action::View(Mode::Blend)));
        assert_eq!(app.mode, Mode::Blend);
        click(&mut app, |a| matches!(a, Action::LaunchEditor(true)));
        assert!(app.mask_mode && app.crop.is_some() && !app.playing);
        let crop = app.crop;
        // A zoomed crop can extend underneath the shell, but the shell owns input.
        app.zoom = 4.0;
        app.mouse_down(120.0, app.workspace().inspector.y + 30.0);
        app.cursor_moved(130.0, app.workspace().inspector.y + 40.0);
        app.mouse_up();
        assert_eq!(app.crop, crop);
        click(&mut app, |a| matches!(a, Action::CancelEdit));
        click(&mut app, |a| matches!(a, Action::LaunchEditor(false)));
        assert!(app.mask_mode && app.crop.is_none());
        let r = app.source_rail().card(1).row;
        app.mouse_down(r.x + 60.0, r.y + 25.0);
        app.mouse_up();
        assert_eq!(app.active, 0, "an editor keeps its owning source");
        assert!(app.masks[1].is_none());
        app.mouse_down(300.0, HEADER_H + 20.0);
        app.cursor_moved(350.0, HEADER_H + 20.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);
        let brush = app.mask_page.brush_diameter;
        click(&mut app, |a| matches!(a, Action::Brush(true)));
        assert!(app.mask_page.brush_diameter > brush);
        click(&mut app, |a| matches!(a, Action::Tool(WorkspacePage::Sources)));
        assert!(!app.mask_mode);
        assert!(app.videos.iter().all(|v| v.last_frame.is_none()));
        assert_eq!(app.mode, Mode::Blend);
    }

    #[test]
    fn duplicate_sources_preserve_time_and_media() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.started && a.t > 0.1));
        app.playing = false;
        let t = app.t;
        let size = std::fs::metadata(&clip).unwrap().len();
        app.key(Key::DuplicateSources);
        assert_eq!(app.t, t);
        assert!(!app.playing);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 1);
        assert_eq!(app.source_file_count(), 1);
        assert_eq!(app.videos.iter().map(|v| v.linked_copy).collect::<Vec<_>>(), [false, true, false]);
        assert!(app.videos.iter().all(|v| v.info.path == clip));
        assert_eq!(std::fs::metadata(&clip).unwrap().len(), size);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.videos.iter().all(|v| v.delivered && !v.pending)));
        for v in &app.videos { assert!((v.shown_pts - app.videos[0].shown_pts).abs() < 1.0 / app.fps); }
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert!(clip.exists());
        app.add_videos(vec![mk_video(&clip)], true);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 2);
        assert!(!app.videos[2].linked_copy);
    }

    #[test]
    fn process_and_export_do_not_emit_hidden_source_tooltips() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.tick(0.0, (1280.0, 800.0), 1.0);
        let button = app.source_rail().card(0).remove_button();
        app.cursor = (button.x + 12.0, button.y + 12.0);
        app.cursor_inside = true;
        let mut source_items = Vec::new();
        app.build_sources(&mut source_items);
        assert!(source_items.iter().any(|i| matches!(i, Item::Text(t) if t.tooltip && t.text == "Remove source")));
        for mode in [WorkspacePage::Process, WorkspacePage::Export] {
            app.zoom = 2.0;
            app.center = (0.7, 0.6);
            app.activate(Action::Tool(mode));
            assert_eq!(app.zoom, 1.0);
            assert_eq!(app.center, (0.5, 0.5));
            let mut items = Vec::new();
            app.build_sources(&mut items);
            assert!(items.is_empty());
        }
    }
    #[test]
    fn source_hover_button_removes_the_target_card() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2); app.vp = (1280.,800.);
        app.videos[1].info.width = 720;
        app.videos[1].info.height = 1280;
        let card = app.source_rail().card(1);
        assert!(card.preview.w > card.thumb.w);
        let remove = card.remove_button();
        assert_eq!(remove.x + remove.w, card.preview.x + card.preview.w);
        app.mouse_down(remove.x+12.,remove.y+12.); app.mouse_up();
        assert_eq!(app.videos.len(),1); assert!(clip.exists());
    }

    #[test]
    fn source_toolbar_crop_reshapes_its_thumb() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2); app.vp = (1280.,1100.);
        let before = app.source_rail().card(1).thumb;
        app.select(1);
        app.activate(Action::LaunchEditor(true));
        let (w,h) = (app.videos[1].info.width as f32, app.videos[1].info.height as f32);
        app.crop = Some(Crop { x: 0., y: 0., w: h/2., h: h/2. });
        app.finish_editor(true);
        assert!(app.videos[1].input_crop.is_some() && app.videos[0].input_crop.is_none());
        let after = app.source_rail().card(1).thumb;
        assert!((after.w/after.h-1.).abs()<1e-3, "the card takes the crop's shape");
        assert!((before.w/before.h-w/h).abs()<1e-3);

    }

    #[test]
    fn duplicate_viewed_source_while_playing_stays_frame_locked() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.started && a.t > 0.1));
        let t = app.t;
        app.duplicate_sources();
        assert!(app.playing);
        assert_eq!(app.t, t);
        assert_eq!(app.videos.len(), 2);
        assert!(tick_until(&mut app, Duration::from_secs(3), |a| a.videos.iter().all(|v| v.delivered)));
        assert!((app.videos[0].shown_pts - app.videos[1].shown_pts).abs() <= 1.0 / app.fps + 1e-6);
    }

    #[test]
    fn header_theme_key_switches_both_ways() {
        use crate::config::HeaderTheme;
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1440., 800.);
        let key = app.theme_toggle();
        assert_eq!(key.x + key.w + 4., app.inspector_toggle().x);
        let (x, y) = (key.x + key.w / 2., key.y + key.h / 2.);
        assert!(!app.titlebar_background(x, y));
        assert_eq!(app.header_theme, HeaderTheme::Dark);
        for theme in [HeaderTheme::Light, HeaderTheme::Dark] {
            app.mouse_down(x, y);
            app.mouse_up();
            assert_eq!(app.header_theme, theme);
            let frame = app.tick(0., app.vp, 1.);
            assert_eq!(frame.clear, if theme == HeaderTheme::Light { hex_color(crate::workspace_theme::PAPER) } else { FRAME_BG });
            assert!(app.rail.visible);
        }
    }

    /// The header row lands where Figma 77:778 puts it (its figleaf export
    /// at the frame's own 1280 width, numbers from the frame's metadata).
    #[test]
    fn header_matches_figma_77_778() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280., 800.);
        let rect = |r: RectPx| (r.x, r.y, r.w, r.h);
        assert_eq!(app.header_layout().height, HEADER_H);
        assert_eq!(rect(app.sidebar_toggle()), (101., 5., 28., 28.));
        assert_eq!(rect(app.theme_toggle()), (1200., 5., 28., 28.));
        assert_eq!(rect(app.inspector_toggle()), (1232., 5., 28., 28.));
        assert_eq!(rect(app.header_tabs()), (406.5, 4., 470., 30.));
        let xs: Vec<_> = app.mode_selector().controls().iter().map(|c| (c.r.x, c.r.w)).collect();
        assert_eq!(xs, [(406.5, 113.), (525.5, 113.), (644.5, 113.), (763.5, 113.)]);
        // A fifth tab keeps the row centred where the four sit.
        app.activate(Action::Tool(WorkspacePage::Crop));
        let five = app.header_tabs();
        assert_eq!((five.x + five.w / 2., five.w), (406.5 + 235., 5. * 113. + 4. * 6.));
        app.activate(Action::Tool(WorkspacePage::Sources));
        // Fullscreen drops the lights (77 + 4) and the blank slot (62 + 4);
        // both flexible spaces share what they leave.
        app.fullscreen = true;
        assert_eq!(app.sidebar_toggle().x, 20.);
        assert_eq!(app.header_tabs().x, 406.5 - 81. + 147. / 2.);
        // Too narrow for both spaces: the tabs shrink and stay clear of the keys.
        app.fullscreen = false;
        app.vp = (720., 600.);
        let tabs = app.header_tabs();
        assert!(tabs.x >= app.sidebar_toggle().x + 28. && tabs.x + tabs.w <= app.theme_toggle().x, "{tabs:?}");
    }

    #[test]
    fn native_titlebar_excludes_controls_content_and_fullscreen() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 800.0);
        // Four permanent tabs; temporary editor tabs share the same header area.
        let tabs = app.header_tabs();
        // Figma 77:778 at 1280: spaces of 259.5 and 239.5 either side.
        assert_eq!((tabs.x, tabs.w, tabs.h), (406.5, 470., 30.));
        assert!(app.titlebar_background(950.0, 20.0));
        assert!(!app.titlebar_background(50.0, 20.0));
        assert!(!app.titlebar_background(110.0, 20.0), "the sidebar key");
        assert!(app.titlebar_background(350.0, 20.0), "no permanent editor tab");
        assert!(!app.titlebar_background(700.0, HEADER_H));
        for mode in [WorkspacePage::Timeline, WorkspacePage::Process, WorkspacePage::Crop, WorkspacePage::Mask, WorkspacePage::Sources] {
            app.select_workspace_mode(WorkspacePage::Sources);
            app.activate(Action::Tool(mode));
            let controls = app.mode_selector().controls();
            assert_eq!(controls.len(), if matches!(mode, WorkspacePage::Crop | WorkspacePage::Mask){5}else{4});
            assert_eq!(controls.iter().filter(|c| c.selected).count(), 1);
            let during = app.header_tabs();
            // The two flexible spaces split what the extra tab leaves.
            assert_eq!((during.x + during.w / 2., during.y, during.h), (tabs.x + tabs.w / 2., tabs.y, tabs.h));
            assert_eq!(during.w, controls.len() as f32 * 113. + (controls.len() - 1) as f32 * 6.);
            for control in &controls {
                assert!(!app.titlebar_background(control.r.x + control.r.w/2.,control.r.y + control.r.h/2.));
                assert_eq!(control.selected,matches!(control.action,Action::Tool(i) if i == mode));
            }
        }
        app.set_cut_mode(true);
        for c in app.controls().iter().filter(|c| c.r.y < HEADER_H) {
            assert!(!app.titlebar_background(c.r.x + c.r.w / 2.0, c.r.y + c.r.h / 2.0));
        }
        app.fullscreen = true;
        assert!(!app.titlebar_background(600.0, 20.0));
        app.fullscreen = false;
        app.show_ui = false;
        assert!(!app.titlebar_background(600.0, 20.0));
    }

    /// Timeline opens with the rail's inspector folded (the clip card above
    /// the rail already names the clip) and keeps its own fold: opening it
    /// there leaves Sources' as it was, and a page switch snaps rather than
    /// slides.
    #[test]
    fn timeline_rail_inspector_starts_folded_and_keeps_its_own_fold() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 900.0);
        assert!(app.workspace().inspector.h > 0.0);
        app.set_cut_mode(true);
        let cut = app.workspace();
        assert_eq!(cut.inspector.h, 0.0);
        assert!(cut.grip.h > 0.0);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleDetail) && !c.selected));
        app.tick(0.0, (1280.0, 900.0), 2.0);
        assert_eq!(app.rail.detail_slide, 0.0);
        app.activate(Action::ToggleDetail);
        app.tick(DETAIL_SLIDE_S, (1280.0, 900.0), 2.0);
        assert!(app.workspace().inspector.h > 0.0);
        assert!(app.rail.show_detail && app.rail.show_detail_cut);
        app.activate(Action::ToggleDetail);
        app.set_cut_mode(false);
        assert!(app.workspace().inspector.h > 0.0);
        app.tick(0.0, (1280.0, 900.0), 2.0);
        assert_eq!(app.rail.detail_slide, 1.0);
    }

    /// The grip along the top edge of the rail's focused inspector
    /// folds the panel down behind the action row over DETAIL_SLIDE_S and
    /// back; the list takes the room, the grip stays reachable, and the
    /// directory row stops answering while the panel is away.
    #[test]
    fn inspector_grip_folds_the_detail_panel_and_the_list_takes_the_room() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 900.0);
        let open = app.workspace();
        assert_eq!((open.inspector.h, open.grip.h), (146., 10.));
        assert_eq!(open.grip.y + open.grip.h, open.inspector.y);
        assert!(open.list.y + open.list.h + RAIL_FOOTER_H <= open.grip.y);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleDetail) && c.selected));
        app.cursor_moved(open.grip.x + 140.0, open.grip.y + 7.0);
        assert!(matches!(app.crop_cursor(), Some(CropCursor::Pointer)));
        app.mouse_down(open.grip.x + 140.0, open.grip.y + 7.0);
        app.mouse_up();
        assert!(!app.rail.show_detail);
        let desc = app.tick(DETAIL_SLIDE_S / 2.0, (1280.0, 900.0), 2.0);
        assert!(desc.animating);
        let mid = app.workspace();
        assert!(mid.inspector.h > 0.0 && mid.inspector.h < 146., "{}", mid.inspector.h);
        assert!(mid.inspector.y > open.inspector.y && mid.list.h > open.list.h);
        assert!(!app.inspector_path_hit(mid.inspector.x + 24.0, mid.inspector.y + 195.0));
        app.tick(DETAIL_SLIDE_S, (1280.0, 900.0), 2.0);
        let shut = app.workspace();
        assert_eq!(shut.inspector.h, 0.0);
        assert_eq!(shut.grip.y + shut.grip.h, open.inspector.y + 146.);
        assert_eq!(shut.list.h, open.list.h + 146.);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleDetail) && !c.selected));
        // The grip rode down with the edge; a click there brings it back.
        app.mouse_down(shut.grip.x + 140.0, shut.grip.y + 7.0);
        app.mouse_up();
        app.tick(DETAIL_SLIDE_S, (1280.0, 900.0), 2.0);
        let back = app.workspace();
        assert_eq!((back.inspector.y, back.inspector.h, back.list.h), (open.inspector.y, 146., open.list.h));
        // Hiding the rail takes the grip with it.
        app.set_sources_visible(false);
        assert_eq!(app.workspace().grip.h, 0.0);
    }

    /// A rail too short for a source card plus the focused inspector has
    /// no inspector at all (cut mode's rail ends at the transport, so a
    /// window that fits Input's inspector need not fit cut mode's), and
    /// the list, however short, never reaches past the transport.
    #[test]
    fn short_rail_drops_the_inspector_instead_of_overlapping_the_transport() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.vp = (1280.0, 800.0);
        let input = app.workspace();
        assert_eq!(input.inspector.h, 146.);
        app.set_cut_default(true);
        // Timeline starts folded; unfold it to test the room it needs.
        app.rail.show_detail_cut = true;
        assert_eq!(app.workspace().inspector.h, input.inspector.h);
        app.vp.1 = 720.;
        let cut = app.workspace();
        assert_eq!((cut.inspector.h, cut.grip.h), (0.0, 0.0));
        assert!(cut.list.y + cut.list.h + RAIL_FOOTER_H <= cut.transport.y);
        app.vp = (1280.0, 1000.0);
        assert_eq!(app.workspace().inspector.h, input.inspector.h);
    }

    #[test]
    fn narrow_timeline_keeps_the_source_sidebar_toggle_available() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        app.vp = (1280.0, 800.0);
        let wide = app.workspace();
        assert!(wide.panel > 0.0 && wide.side.w > 0.0 && !wide.mini);
        app.vp = (960.0, 800.0);
        let narrow = app.workspace();
        assert_eq!((narrow.rail, narrow.side.w), (wide.rail, 0.));
        let toggle = app.sidebar_toggle();
        app.mouse_down(toggle.x + 8., toggle.y + 8.);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, app.vp, 1.);
        assert!(app.workspace().mini);
        app.mouse_down(toggle.x + 8., toggle.y + 8.);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, app.vp, 1.);
        assert_eq!(app.workspace().rail, wide.rail);
        app.vp = (1280.0, 800.0);
        assert!(app.workspace().panel > 0.0);
    }

    /// The header's sidebar toggle (Figma 278:573) hides the Sources rail:
    /// the canvas takes the width, the rail's own controls go with it, the
    /// shared selector stays put, and the state survives a mode switch.
    #[test]
    fn sidebar_toggle_hides_the_source_rail_and_survives_mode_switches() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (1280.0, 800.0);
        let tabs = app.header_tabs();
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleSources) && c.selected));
        let r = app.sidebar_toggle();
        assert_eq!((r.x, r.y, r.w, r.h), (101., 5., 28., 28.));
        assert!(tabs.x >= r.x + r.w + 4.);
        app.mouse_down(r.x + 16.0, r.y + 14.0);
        app.mouse_up();
        assert!(!app.rail.visible);
        // The panel slides out over RAIL_SLIDE_S: half-way the layout has
        // given the canvas part of the width while the cards keep theirs
        // and sit partly off-screen; settled, the rail is gone.
        app.tick(RAIL_SLIDE_S / 2.0, (1280.0, 800.0), 2.0);
        let mid = app.workspace();
        assert!(mid.rail > 0.0 && mid.rail < SOURCES_DEFAULT_W, "{}", mid.rail);
        assert_eq!((mid.panel, mid.canvas.x, mid.list.w), (SOURCES_DEFAULT_W, mid.rail, SOURCES_DEFAULT_W));
        assert_eq!(app.source_rail().card(0).row.w, SOURCES_DEFAULT_W - 24.0);
        assert!(app.source_rail().card(0).row.x < 12.0);
        let desc = app.tick(RAIL_SLIDE_S, (1280.0, 800.0), 2.0);
        assert!(!desc.animating || app.playing);
        let l = app.workspace();
        // Settled, the rail is the mini strip: the toggle at its top and a
        // keycap per clip, the cards and their controls gone.
        assert!(l.mini);
        assert_eq!((l.rail, l.canvas.x, l.canvas.w, l.panel, l.inspector.h), (RAIL_MINI_W, RAIL_MINI_W, 1280.0 - RAIL_MINI_W - 10., 0.0, 0.0));
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleSources) && !c.selected));
        let t = app.header_tabs();
        assert_eq!((t.x, t.y, t.w, t.h), (tabs.x, tabs.y, tabs.w, tabs.h));
        let mini = app.sidebar_toggle();
        assert_eq!((mini.x, mini.y), (r.x, r.y));
        // Clicking where a card used to be reaches the canvas, not a clip;
        // a keycap in the strip still picks its clip.
        app.mouse_down(60.0, HEADER_H + 80.0);
        app.mouse_up();
        assert_eq!(app.active, 0);
        let cap = app.source_rail().card(1).row;
        assert!(cap.x >= 0.0 && cap.x + cap.w <= RAIL_MINI_W && cap.y == app.source_rail().card(0).row.y + RAIL_MINI_PITCH);
        app.mouse_down(cap.x + 16.0, cap.y + 16.0);
        app.mouse_up();
        assert_eq!(app.active, 1);
        app.key(Key::Char('1'));
        app.key(Key::Char('m'));
        assert!(app.mask_mode);
        assert_eq!(app.workspace().rail, RAIL_MINI_W);
        let mini = app.sidebar_toggle();
        app.mouse_down(mini.x + 16.0, mini.y + 14.0);
        app.mouse_up();
        assert!(app.rail.visible && app.mask_mode);
        app.tick(RAIL_SLIDE_S, (1280.0, 800.0), 2.0);
        assert_eq!(app.workspace().rail, SOURCES_DEFAULT_W);
        // Timeline mode keeps the rail beside the video and a click there
        // re-cuts the chosen clip; the toggle hides it there too.
        app.key(Key::Char('m'));
        app.vp = (1280.0, 1100.0);
        app.set_cut_mode(true);
        assert!(app.cut_mode);
        let l = app.workspace();
        assert_eq!((l.rail, l.canvas.x, l.transport.x, l.timeline.x), (SOURCES_DEFAULT_W, SOURCES_DEFAULT_W, 0.0, 0.0));
        assert!(l.canvas.x + l.canvas.w <= l.side.x);
        let second = app.source_rail().card(1).row;
        assert!(second.y + second.h <= l.list.y + l.list.h, "two cards fit at this height");
        app.mouse_down(second.x + 60.0, second.y + 25.0);
        app.mouse_up();
        assert_eq!(app.active, 1);
        assert!(app.cut_mode && app.cut_video == 1);
        let r = app.sidebar_toggle();
        app.mouse_down(r.x + 16.0, r.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        let l = app.workspace();
        assert!(!app.rail.visible && app.cut_mode);
        assert_eq!((l.rail, l.canvas.x), (RAIL_MINI_W, RAIL_MINI_W));
        app.mouse_down(mini.x + 16.0, mini.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        // The right toggle slides the timeline's inspector off the right
        // edge, independently of the rail, and the canvas takes the width.
        let t = app.inspector_toggle();
        assert!(app.controls().iter().any(|c| matches!(c.action, Action::ToggleInspector) && c.selected));
        assert!(app.controls().iter().all(|c| !matches!(c.action, Action::Cut(CutAction::Export)) || c.r.x + c.r.w <= t.x));
        let before = app.workspace();
        assert_eq!((before.side.x, before.side.w), (1280.0 - CUT_SIDE_W, CUT_SIDE_W));
        app.mouse_down(t.x + 16.0, t.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S / 2.0, (1280.0, 1100.0), 2.0);
        let mid = app.workspace();
        assert!(mid.side.x > before.side.x && mid.side.x < 1280.0 && mid.side.w == CUT_SIDE_W);
        assert_eq!(mid.canvas.x + mid.canvas.w, mid.side.x);
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        let l = app.workspace();
        assert!(!app.show_inspector && app.rail.visible);
        assert_eq!((l.side.w, l.canvas.x + l.canvas.w, l.rail), (0.0, 1270.0, SOURCES_DEFAULT_W));
        app.mouse_down(t.x + 16.0, t.y + 14.0);
        app.mouse_up();
        app.tick(RAIL_SLIDE_S, (1280.0, 1100.0), 2.0);
        assert_eq!(app.workspace().side.x, before.side.x);
        app.set_cut_mode(false);
        let card = app.source_rail().card(0).row;
        assert_eq!((card.y, card.h), (HEADER_H + RAIL_HEAD_H + SOURCE_LIST_TOP_PAD, app.source_rail().rows[0].pitch - 12.0));
        let thumb = app.source_rail().card(0).thumb;
        let info = &app.videos[0].info;
        assert!((thumb.w / thumb.h - info.width as f32 / info.height as f32).abs() < 1e-5);
        assert_eq!(app.source_rail().card(1).row.y - card.y, app.source_rail().rows[0].pitch);
    }

    #[test]
    fn sources_scroll_by_pixels_and_hit_partially_visible_rows() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 12);
        app.vp = (720.0, 480.0);
        for expanded in [true, false] {
            app.set_sources_visible(expanded);
            app.rail.scroll = 0.0;
            let list = app.workspace().list;
            app.cursor_moved(20.0, list.y + 12.0);
            let before = app.source_rail().card(0).row.y;
            app.scroll(0.0, -7.5);
            assert_eq!(app.source_rail().visible.start, 0);
            assert!((app.source_rail().card(0).row.y - (before - 7.5)).abs() < 0.001);
            app.scroll(0.0, -2.25);
            assert!((app.source_rail().scroll - 9.75).abs() < 0.001);

            // The last visible row is included even when only its top fits.
            let last = app.source_rail().visible.end - 1;
            let row = app.source_rail().card(last).bounds;
            assert!(row.y < list.y + list.h);
            app.mouse_down(row.x + row.w / 2.0, row.y + 1.0);
            app.mouse_up();
            assert_eq!(app.active, last);

            app.cursor_moved(20.0, list.y + 12.0);
            app.scroll(0.0, -100000.0);
            assert_eq!(app.source_rail().scroll, app.source_rail().max_scroll);
            let end = app.source_rail().card(11).row;
            assert!(end.y + end.h <= list.y + list.h + 0.001);
            app.scroll(0.0, 100000.0);
            assert_eq!(app.source_rail().scroll, 0.0);
        }
    }

    #[test]
    fn workspace_geometry_and_scroll_keep_every_clip_reachable() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 9);
        for vp in [(720.0, 480.0), (900.0, 520.0), (1280.0, 800.0)] {
            app.vp = vp;
            let l = app.workspace();
            assert_eq!(l.canvas.x, l.rail);
            let bar = l.surface.button_bar.unwrap().r;
            assert_eq!((l.canvas.y + l.canvas.h, bar.y + bar.h), (bar.y, l.transport.y));
            for c in app.controls() {
                assert!(c.r.x + c.r.w <= vp.0, "control overflow at {vp:?}: {}", c.label);
            }
            app.key(Key::Char('9'));
            assert_eq!(app.active, 8);
            assert!(app.source_rail().visible.contains(&8));
            let r = app.source_rail().card(8).row;
            assert!(r.y + r.h <= l.list.y + l.list.h);
            app.cursor_moved(20.0, l.list.y + 12.0);
            app.scroll(0.0, 40.0);
            assert!(app.source_rail().visible.start < 8);
        }
        app.key(Key::Enter);
        let c = app.workspace().canvas;
        assert_eq!((c.x, c.y, c.w, c.h), (0.0, 0.0, 1280.0, 800.0));
    }

    #[test]
    fn side_by_side_press_focuses_the_clip_under_it_before_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.mode = Mode::SideBySide;
        assert_eq!(app.active, 0);
        let r = app.content_rect(2);
        app.mouse_down(r.x + r.w / 2., r.y + r.h / 2.);
        assert_eq!(app.active, 2, "focus moves on the press, not the release");
        // The ring follows: one orange border, on the focused picture.
        let rings = |app: &mut App| app.tick(0., (1280., 800.), 1.).items.iter().filter_map(|i| match i {
            Item::Rect(r) if r.border_w == FOCUS_RING_W && r.border_color == hex_color(SOURCE_RING) && r.color[3] == 0. => Some(r.r),
            _ => None,
        }).collect::<Vec<_>>();
        let ring = rings(&mut app);
        assert_eq!(ring.len(), 1);
        let cell = app.video_cell(2);
        assert!(ring[0].x >= cell.x - 0.5 && ring[0].x + ring[0].w <= cell.x + cell.w + 0.5);
        assert!(app.drag.is_some(), "the same press can still pan");
        app.mouse_up();
        assert_eq!(app.active, 2);
        // One picture on screen: a press on the canvas changes nothing.
        app.mode = Mode::Overlay;
        let r = app.content_rect(2);
        app.mouse_down(r.x + 4., r.y + 4.);
        app.mouse_up();
        assert_eq!(app.active, 2);
        assert!(rings(&mut app).is_empty(), "one picture needs no ring");
    }

    #[test]
    fn side_by_side_zoom_anchors_inside_the_correct_workspace_cell() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.mode = Mode::SideBySide;
        let r = app.content_rect(1);
        let pointer = (r.x + r.w * 0.6, r.y + r.h * 0.4);
        app.cursor_moved(pointer.0, pointer.1);
        app.pinch(0.5);
        let zoomed = app.content_rect(1);
        assert!(((pointer.0 - zoomed.x) / zoomed.w - 0.6).abs() < 0.001);
        assert!(((pointer.1 - zoomed.y) / zoomed.h - 0.4).abs() < 0.001);
        let old = app.zoom;
        app.cursor_moved(80.0, HEADER_H + 80.0);
        app.pinch(0.5);
        assert_eq!(app.zoom, old, "pinching the source list must not zoom the image");
    }

    #[test]
    fn canvas_bar_metrics_match_across_all_pages() {
        for vp in [(720.,480.),(1280.,800.),(1920.,1080.)] {
        let viewport = PageViewport::new(vp, true);
            let sources = Workspace::new(vp, true, false, true, 0., 1., 1., 1., None);
            let timeline = Workspace::new(vp, true, true, false, 0., 1., 1., 1., None);
            let export = crate::export_page::Layout::new(viewport);
            let process = crate::processor_gui::Panel::default();
            for (picture, bar) in [
                (sources.canvas, sources.surface.button_bar.unwrap()),
                (timeline.canvas, timeline.surface.button_bar.unwrap()),
                (export.video, export.canvas.button_bar.unwrap()),
            ] {
                assert_eq!(picture.y, HEADER_H);
                assert_eq!((bar.r.x, bar.r.y, bar.r.w, bar.r.h),
                    (picture.x, picture.y + picture.h, picture.w, 40.));
                let button = bar.trailing(60.);
                assert_eq!((button.y, button.h), (bar.r.y + 8., 24.));
            }
            let picture = process.viewer(viewport);
            let bar = process.tool_bar(viewport);
            assert_eq!(bar.r.y, picture.y + picture.h);
            assert_eq!(bar.r.h, if picture.w < crate::processor_gui::TWO_ROW_BAR_W { 70. } else { 40. });
        }
    }

    #[test]
    fn export_canvas_shares_zoom_and_excludes_attached_controls() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.select_workspace_mode(WorkspacePage::Export);
        app.vp=(1280.,800.);
        app.playing=false;
        let base=app.base_rect(app.active);
        let pointer=(base.x+base.w*0.6,base.y+base.h*0.4);
        app.cursor_moved(pointer.0,pointer.1);
        app.pinch(0.5);
        let picture=app.content_rect(app.active);
        assert!(((pointer.0-picture.x)/picture.w-0.6).abs()<0.001);
        assert!(((pointer.1-picture.y)/picture.h-0.4).abs()<0.001);
        let zoom=app.zoom;
        let layout=crate::export_page::Layout::new(PageViewport::new(app.vp, true));
        for r in [layout.transport,layout.sidebar] {
            app.cursor_moved(r.x+10.,r.y+10.);
            app.pinch(0.5);
            assert_eq!(app.zoom,zoom);
        }
        app.cursor_moved(pointer.0,pointer.1);
        let before=app.center;
        app.scroll(10.,10.);
        assert_ne!(app.center,before);
        let mut items=Vec::new();
        app.export_page.draw(&mut items,app.page_viewport(),app.active,3,&app.videos[app.active].info,app.cursor,0.,true,app.view());
        let shown=items.iter().find_map(|i|if let Item::Video{r,..}=i{Some(*r)}else{None}).unwrap();
        let expected=app.content_rect(app.active);
        assert_eq!((shown.x,shown.y,shown.w,shown.h),(expected.x,expected.y,expected.w,expected.h));
        app.actual_size();
        assert!((app.content_rect(app.active).w*app.scale-app.videos[app.active].info.width as f32).abs()<0.01);
    }

    #[test]
    fn number_keys_pick_clips_and_v_cycles_views() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2);
        app.key(Key::Char('2'));
        assert_eq!(app.active, 1);
        app.key(Key::Char('3')); // no third clip: ignored
        assert_eq!(app.active, 1);
        app.key(Key::Char('1'));
        assert_eq!(app.active, 0);
        assert_eq!(app.mode, Mode::Overlay, "number keys no longer pick views");
        app.key(Key::Char('v'));
        assert_eq!(app.mode, Mode::SideBySide);
        app.key(Key::Char('V'));
        app.key(Key::Char('V'));
        assert_eq!(app.mode, Mode::Blend, "Shift-V wraps backwards");
    }

    #[test]
    fn mask_menu_imports_exports_clears_and_toggles_autodetect() {
        use crate::open::MenuAction as M;
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 1);
        assert!(app.mask_menu().is_none(), "no Mask menu outside mask mode");
        app.menu(M::MaskClear);
        app.menu(M::MaskImport);
        assert!(app.take_cmds().is_empty() && !app.mask_mode);
        app.key(Key::Char('m'));
        assert_eq!(app.mask_menu(), Some(crate::open::MaskMenu { autodetect: false, enabled: true }));
        app.mask_page.brush_diameter = 8.0;
        pointer_down(&mut app, 160.0, 90.0);
        app.mouse_up();
        let painted = app.masks[0].as_ref().unwrap().pixels.clone();
        assert!(painted.contains(&255));
        // Export asks the runner for a destination, then writes there.
        app.menu(M::MaskExport);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::ExportMask(p)] if p.extension().is_some_and(|e| e == "png")));
        let out = std::env::temp_dir().join(format!("abner-menu-mask-{}", std::process::id()));
        app.export_mask_to(out.clone());
        assert!(tick_until(&mut app, Duration::from_secs(2), |a| a.mask_page.save.is_none()));
        let out = out.with_extension("png");
        assert!(out.exists(), "{}", app.mask_page.status);
        // Clear empties the mask as one undo step.
        app.menu(M::MaskClear);
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        // Import brings the exported pixels back; undo returns to clear.
        app.menu(M::MaskImport);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::ImportMask(_)]));
        app.import_mask(&out);
        assert!(app.mask_page.status.starts_with("Imported"), "{}", app.mask_page.status);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        app.activate(Action::UndoMask);
        assert!(app.masks[0].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        app.activate(Action::UndoMask);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        std::fs::remove_file(&out).unwrap();
        // A file that is not a mask for this picture changes nothing.
        app.import_mask(std::path::Path::new("/nonexistent/mask.png"));
        assert!(app.mask_page.status.starts_with("Import failed"), "{}", app.mask_page.status);
        assert_eq!(app.masks[0].as_ref().unwrap().pixels, painted);
        // Autodetect is a tick that follows the panel, whoever toggled it.
        app.menu(M::MaskAutodetect);
        assert!(app.mask_menu().unwrap().autodetect);
        app.key(Key::Char('d'));
        assert!(!app.mask_menu().unwrap().autodetect);
        // The crop marquee is not mask painting.
        app.key(Key::Char('c'));
        assert!(app.mask_menu().is_none());
    }

    #[test]
    fn mask_painting_tracks_zoom_focus_and_export() {
        let Some(clip) = test_clip() else { return; };
        let mut app = mk_app(&clip, 2);
        app.mode = Mode::SideBySide;
        app.key(Key::Char('m'));
        assert!(!app.playing);
        assert!(app.mask_mode);
        app.mask_page.brush_diameter = 8.0;
        app.mouse_down(640.0, 790.0); // bottom letterbox
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);
        // Map image pixels through the workspace canvas.
        pointer_down(&mut app, 160.0, 90.0);
        pointer_move(&mut app, 200.0, 90.0);
        app.mouse_up();
        let mask = app.masks[0].as_ref().unwrap();
        assert_eq!(mask.pixels[90 * 320 + 160], 255);
        assert_eq!(mask.pixels[90 * 320 + 180], 255);
        assert_eq!(mask.pixels[90 * 320 + 200], 255);
        assert_eq!(mask.pixels[70 * 320 + 180], 0);
        // Pinch in mask mode must use the full-window fit, not the SBS cell.
        pointer_move(&mut app, 160.0, 90.0);
        app.pinch(1.0);
        assert_eq!(app.center, (0.5, 0.5));
        pointer_down(&mut app, 160.0, 110.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().pixels[110 * 320 + 160], 255);
        // The status line is not a paint target (zoomed, video covers it).
        let revision = app.masks[0].as_ref().unwrap().revision;
        app.mouse_down(300.0, 790.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, revision);
        app.key(Key::Char('+'));
        assert!(app.mask_page.brush_diameter > 8.0);
        app.key(Key::Char('-'));
        assert!((app.mask_page.brush_diameter - 8.0).abs() < 0.01);
        app.key(Key::Enter);
        app.select(1);
        app.key(Key::Char('m'));
        assert!(app.masks[1].as_ref().unwrap().pixels.iter().all(|p| *p == 0));
        pointer_down(&mut app, 160.0, 90.0);
        app.cursor_left();
        assert!(!app.mask_page.painting);
        assert!(!app.brush_cursor_visible());
        let output_video = std::env::temp_dir().join(format!("abner-focused-{}.mp4", std::process::id()));
        app.videos[1].info.path = output_video.clone();
        app.key(Key::Char('s'));
        assert!(tick_until(&mut app, Duration::from_secs(2), |a| a.mask_page.save.is_none()));
        assert!(app.mask_page.status.starts_with("Saved"), "{}", app.mask_page.status);
        let output = mask::output_path(&output_video);
        assert!(output.exists());
        std::fs::remove_file(output).unwrap();
        app.key(Key::Enter);
        assert_eq!(app.mode, Mode::SideBySide);
        app.select(0);
        app.key(Key::Char('m'));
        assert_eq!(app.masks[0].as_ref().unwrap().revision, revision);
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(app.masks[0].is_some());
        assert!(!app.mask_mode);
        app.add_videos(vec![mk_video(&clip), mk_video(&clip)], true);
        assert!(app.masks[0].is_some(), "opening a new file preserves existing masks");
        assert!(app.masks[app.active..].iter().all(Option::is_none));
    }

    #[test]
    fn fullscreen_process_rail_overlays_the_picture_and_preserves_the_workspace_preference() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280., 800.);
        app.select_workspace_mode(WorkspacePage::Process);
        app.set_sources_visible(false);
        app.tick(0., vp, 1.);
        app.key(Key::Enter);
        let picture = app.gesture_base(640., 400.);
        app.cursor_moved(10., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert!(!app.page_viewport().panel_visible());
        app.cursor_moved(1., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        let moving = app.page_viewport();
        assert!(moving.sidebar_width > 0. && moving.sidebar_width < moving.panel_width);
        app.cursor_moved(moving.panel_width + 16., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.page_viewport().panel_x, 0.);
        let open_picture = app.gesture_base(640., 400.);
        assert_eq!((picture.x, picture.y, picture.w, picture.h),
            (open_picture.x, open_picture.y, open_picture.w, open_picture.h));
        let edit = app.processors.pipeline_button(app.page_viewport());
        app.mouse_down(edit.x + 2., edit.y + 2.);
        assert!(app.processors.modal_open());
        app.cursor_moved(800., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.page_viewport().panel_x, 0.);
        app.key(Key::Escape);
        assert!(!app.processors.modal_open());
        for _ in 0..2 { app.mouse_down(20., 1.); app.mouse_released(); }
        assert!(app.fullscreen);
        app.cursor_moved(moving.panel_width + 40., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        assert!(app.page_viewport().panel_x < 0.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert!(!app.page_viewport().panel_visible());
        app.key(Key::Enter);
        assert!(!app.rail.visible && !app.page_viewport().panel_visible());
    }

    #[test]
    fn fullscreen_process_inspector_slides_over_the_picture_and_accepts_input() {
        let clip = test_clip().unwrap();
        let mut app = mk_app(&clip, 1);
        let mut registry = abner_processor_api::Registry::default();
        registry.register(Box::new(TestProcessor)).unwrap();
        app.set_processors(registry);
        app.processors.start("test.processor", serde_json::json!({})).unwrap();
        let vp = (1280., 800.);
        app.set_inspector_visible(false);
        app.tick(0., vp, 1.);
        app.key(Key::Enter);
        app.cursor_moved(vp.0 - 10., 400.);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0);
        let picture = app.gesture_base(640., 400.);
        app.cursor_moved(vp.0 - 1., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        let pane = app.processors.side_rect(vp);
        assert!(pane.x < vp.0 && pane.x > vp.0 - pane.w);
        assert!(!app.page_viewport().panel_visible());
        app.cursor_moved(vp.0 - pane.w - 16., 400.);
        let frame = app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0 - pane.w);
        assert!(frame.items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "SETTINGS")));
        let after = app.gesture_base(640., 400.);
        assert_eq!((picture.x, picture.y, picture.w, picture.h), (after.x, after.y, after.w, after.h));
        // Use the inspector's preset field while the video stays fullscreen
        // (the on/off switch this used left the inspector in f931ade). The
        // field sits 14px under the PRESETS heading's top.
        let heading = frame.items.iter().find_map(|i| match i {
            Item::Text(t) if t.text == "PRESETS" => Some((t.x, t.y)), _ => None }).unwrap();
        app.mouse_down(heading.0 + 10., heading.1 + 25.);
        app.mouse_up();
        assert!(app.processors.dropdown_open());
        assert!(app.fullscreen);
        app.key(Key::Escape);
        assert!(!app.processors.dropdown_open() && app.fullscreen, "Escape closes the menu first");
        app.cursor_moved(vp.0 - pane.w - 40., 400.);
        app.tick(RAIL_SLIDE_S / 2., vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, pane.x);
        app.tick(RAIL_SLIDE_S, vp, 1.);
        assert_eq!(app.processors.side_rect(vp).x, vp.0);
        app.key(Key::Enter);
        app.tick(0., vp, 1.);
        assert!(!app.show_inspector && app.processors.side_rect(vp).w == 0.);
    }

    #[test]
    fn footer_fullscreen_and_enter_share_the_video_view_across_pages() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for page in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process, WorkspacePage::Export] {
            app.select_workspace_mode(page);
            app.tick(0., (720., 480.), 1.);
            let button = app.footer_fullscreen();
            assert!(button.x >= 0. && button.x + button.w <= app.vp.0, "{page:?}");
            app.mouse_down(button.x + button.w / 2., button.y + button.h / 2.);
            assert!(app.fullscreen && !app.show_ui, "{page:?}");
            app.key(Key::Enter);
            assert!(!app.fullscreen && app.show_ui, "{page:?}");
            assert_eq!(app.workspace_mode(), page);
            // A double-click on the player does the same, and undoes it.
            let c = app.canvas();
            let (x, y) = (c.x + c.w / 2., c.y + c.h / 2.);
            app.mouse_down(x, y);
            app.mouse_up();
            assert!(!app.fullscreen && app.show_ui, "one click is not fullscreen ({page:?})");
            app.mouse_down(x + 40., y);
            app.mouse_up();
            assert!(!app.fullscreen, "a second click elsewhere is not a double-click ({page:?})");
            app.mouse_down(x + 40., y);
            assert!(app.fullscreen && !app.show_ui, "{page:?}");
            app.mouse_up();
            app.mouse_down(x, y);
            app.mouse_up();
            assert!(app.fullscreen, "{page:?}");
            app.mouse_down(x, y);
            assert!(!app.fullscreen && app.show_ui, "{page:?}");
            app.mouse_up();
            assert_eq!(app.workspace_mode(), page);
        }
    }

    #[test]
    fn source_copy_is_in_the_canvas_toolbar() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        for cut_mode in [false, true] {
            app.set_cut_mode(cut_mode);
            for (vp, rail_slide) in [((720., 480.), 1.), ((1280., 800.), 1.), ((1280., 800.), 0.)] {
                app.vp = vp;
                app.rail.slide = rail_slide;
                let controls = app.controls();
                let copy = controls.iter().find(|c| matches!(c.action, Action::CopySource)).unwrap();
                let bar = app.workspace().surface.button_bar.unwrap();
                let content = bar.content();
                assert_eq!(copy.label, if cut_mode { "Save Cut" } else { "Save Copy" });
                assert!(copy.r.x >= content.x && copy.r.x + copy.r.w <= content.x + content.w);
                let export = controls.iter().find(|c| matches!(c.action, Action::Export)).unwrap();
                assert_eq!(copy.r.x + copy.r.w + ButtonBar::GAP, export.r.x);
                assert_eq!(export.r.x + export.r.w, content.x + content.w);
                assert!(controls.iter().filter(|c| c.r.y >= bar.r.y && c.r.y < bar.r.y + bar.r.h).all(|c|
                    matches!(c.action, Action::CopySource | Action::Export) || c.r.x + c.r.w <= copy.r.x));
                let mut items = Vec::new();
                if cut_mode { app.build_cut_hud(&mut items, vp); }
                else { app.build_hud(&mut items, vp); }
                assert!(items.iter().any(|i| matches!(i, Item::Label(t) if t.string == copy.label)));
                if !cut_mode {
                    for label in ["Mask", "M", "Crop", "C", "Pipeline", "⌘P"] {
                        if !["M", "C", "⌘P"].contains(&label) || bar.content().w >= 528. {
                            assert!(items.iter().any(|i| matches!(i, Item::Label(t) if t.string == label)));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn canvas_selector_hits_each_visible_segment_at_wide_and_narrow_sizes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        for width in [1280., 720.] {
            app.vp = (width, 800.);
            app.set_sources_width(324.);
            let canvas = app.workspace().surface;
            let buttons: Vec<_> = app.view_buttons(canvas).collect();
            assert_eq!(buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(),
                ["Single", "Wipe", "Blend", "Checker", "Difference", "Side by side"]);
            // The row rests on the picture, which a view change can move:
            // each press finds its button where it is now.
            for label in buttons.iter().map(|b| b.label.clone()).collect::<Vec<_>>() {
                let b = app.view_buttons(canvas).find(|b| b.label == label).unwrap();
                assert!(b.r.x >= canvas.r.x && b.r.x + b.r.w <= canvas.r.x + canvas.r.w);
                app.mouse_down(b.r.x + b.r.w / 2., b.r.y + b.r.h / 2.);
                app.mouse_up();
                match b.action {
                    Action::LaunchEditor(crop) => {
                        assert!(app.editor.is_some());
                        assert_eq!(app.crop.is_some(), crop);
                        app.finish_editor(false);
                    }
                    Action::View(mode) => assert_eq!(app.mode, mode),
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn compact_source_bar_keeps_all_actions_reachable() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.vp = (720., 480.);
        app.set_sources_width(324.);
        app.mode = Mode::Blend;
        let bar = app.workspace().surface.button_bar.unwrap();
        let controls = app.controls();
        let mut buttons: Vec<_> = controls.iter().filter(|c| c.r.y >= bar.r.y && c.r.y < bar.r.y + bar.r.h).collect();
        buttons.sort_by(|a, b| a.r.x.total_cmp(&b.r.x));
        assert_eq!(buttons.len(), 7);
        assert!(buttons.windows(2).all(|pair| pair[0].r.x + pair[0].r.w <= pair[1].r.x));
        app.key(Key::OpenPipeline);
        assert_eq!(app.workspace_mode(), WorkspacePage::Process);
    }

    #[test]
    fn source_copy_uses_the_focused_file_and_retains_both_sources() {
        let Some(clip) = test_clip() else { return };
        let first = crate::media_io::copy_source_file(&clip).unwrap();
        let mut app = mk_app(&clip, 1);
        app.add_videos(vec![mk_video(&first)], false);
        app.set_cut_mode(true);
        let cut = app.cut.as_mut().unwrap();
        cut.snap = Snap::Frame;
        cut.set_in(0.);
        cut.set_out(1.);
        assert!(cut.cut_selection());
        let button = app.controls().into_iter().find(|c| matches!(c.action, Action::CopySource)).unwrap();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        app.key(Key::Render);
        assert!(app.write_dialog.is_some() && app.source_copy.is_none());
        app.key(Key::Enter);
        assert!(app.control_dead(&Action::CopySource));
        app.mouse_down(button.r.x + button.r.w / 2., button.r.y + button.r.h / 2.);
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| a.source_copy.is_none()));
        let cmds = app.take_cmds();
        let [Cmd::OpenExportAsSource(dest)] = cmds.as_slice() else { panic!("expected one copy"); };
        assert_eq!(dest.parent(), first.parent());
        assert!(dest.file_stem().unwrap().to_string_lossy().starts_with(&format!("{}.render", first.file_stem().unwrap().to_string_lossy())));
        let rendered = probe::probe(dest).unwrap();
        assert!((rendered.duration - 3.).abs() < 0.05);
        let second = crate::media_io::copy_source_file(&first).unwrap();
        assert_eq!(std::fs::read(&second).unwrap(), std::fs::read(&first).unwrap());
        // Use the runner's loader and additive source path.
        app.add_videos(vec![crate::load_video(dest, app.cache_bytes()).unwrap()], false);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.videos[0].info.path, clip);
        assert_eq!(app.videos[1].info.path, first);
        assert_eq!(app.videos[app.active].info.path, *dest);
        drop(app);
        for path in [&first, dest, &second] {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn source_copy_failure_does_not_add_a_source() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.source_copy = Some(Job::spawn(&app.wake, |_| Err("disk full".into())));
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.source_copy.is_some() && Instant::now() < deadline {
            app.poll_source_copy();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(app.source_copy.is_none());
        assert!(app.fresh_notice().unwrap().contains("disk full"));
        assert!(!app.take_cmds().iter().any(|c| matches!(c, Cmd::OpenCopiedSource(_))));
        assert_eq!(app.videos.len(), 1);
    }

    #[test]
    fn lossless_export_is_disabled_for_applied_crops() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
        app.export_page.apply(crate::export_page::Action::Lossless);
        assert!(app.export_page.lossless);
        // An upright MP4's crop is written as container metadata, so the
        // copy stays; a crop the container cannot carry needs rendering.
        app.videos[0].input_crop = Some(Crop { x: 0., y: 0., w: 64., h: 64. });
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
        assert!(app.export_page.lossless);
        app.videos[0].info.rotation = Some(90.);
        app.update_export_copy_availability();
        assert_eq!(app.export_page.source_status.reason(), Some("Crop edits require rendering"));
        assert!(!app.export_page.lossless);
        app.videos[0].info.rotation = None;
        app.videos[0].input_crop = None;
        app.update_export_copy_availability();
        assert!(app.export_page.source_status.reason().is_none());
    }

    #[test]
    fn edit_copy_commands_target_the_focused_source() {
        use crate::open::MenuAction;

        let mut empty = App::new(Vec::new(), &crate::config::Config::default());
        empty.menu(MenuAction::CopyFile);
        empty.menu(MenuAction::CopyPathname);
        assert!(empty.take_cmds().is_empty());

        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let focused = clip.with_file_name("second clip.mp4");
        app.videos[1].info.path = focused.clone();
        app.select(1);
        app.take_cmds();
        app.menu(MenuAction::CopyFile);
        assert!(matches!(app.take_cmds().as_slice(), [Cmd::CopyFile(path)] if path == &focused));
        app.menu(MenuAction::CopyPathname);
        assert!(matches!(
            app.take_cmds().as_slice(),
            [Cmd::CopyPathname(path)] if path == &focused
        ));
    }

    /// R8: a finished job wakes the loop through the runner's waker, so the
    /// loop need not stay hot while one runs.
    #[test]
    fn finished_jobs_call_the_installed_wake() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = wakes.clone();
        app.set_wake(std::sync::Arc::new(move || { count.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.videos[0].delivered), "no frame delivered");
        let before = wakes.load(std::sync::atomic::Ordering::SeqCst);
        app.menu(crate::open::MenuAction::CopyFrame);
        assert!(app.frame_copy.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while wakes.load(std::sync::atomic::Ordering::SeqCst) == before {
            assert!(Instant::now() < deadline, "the finished job never woke the loop");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.take_frame_png().is_some(), "woken before the result was readable");
    }

    #[test]
    fn copy_frame_encodes_the_shown_frame_as_rgb_png() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.videos[0].delivered), "no frame delivered");
        assert!(app.videos[0].last_frame.is_none(), "plain playback keeps no app-side copy");
        app.menu(crate::open::MenuAction::CopyFrame);
        assert!(app.frame_copy.is_some(), "the shown frame was not in the cache");
        let deadline = Instant::now() + Duration::from_secs(5);
        let got = loop {
            if let Some(got) = app.take_frame_png() { break got; }
            assert!(Instant::now() < deadline, "encode never finished");
            std::thread::sleep(Duration::from_millis(10));
        };
        let (png, w, h) = got.expect("encode failed");
        assert_eq!((w, h), (320, 180));
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (320, 180, png::ColorType::Rgb));
        assert!(buf.iter().any(|&b| b != 0), "a black frame: the pixels did not come through");

        let mut empty = App::new(Vec::new(), &crate::config::Config::default());
        assert!(!empty.can_export());
        empty.menu(crate::open::MenuAction::CopyFrame);
        assert!(empty.frame_copy.is_none());
        empty.menu(crate::open::MenuAction::Reveal);
        assert!(empty.take_cmds().is_empty());
    }

    /// The crop marquee: it starts on the whole frame, the corners resize
    /// and the body moves (both staying inside the image), it takes the
    /// pointer away from the brush while it is up, and S writes the mask
    /// and the video pixels cut to the SAME rectangle — that pairing is
    /// the whole point of the feature.
    #[test]
    fn crop_marquee_drags_and_exports_mask_and_video_at_one_size() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.set_sources_width(280.0);
        app.key(Key::Char('m'));
        // The export needs real pixels, so wait for a decoded frame.
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.videos[0].last_frame.is_some()),
            "mask mode never captured a frame to crop"
        );
        // The crop and video share the workspace image transform.
        app.key(Key::Char('c'));
        assert_eq!(app.crop, Some(Crop { x: 0.0, y: 0.0, w: 320.0, h: 180.0 }));
        assert!(!app.brush_cursor_visible(), "the marquee owns the pointer");

        // Drag the SE handle in to a quarter frame.
        pointer_down(&mut app, 320.0, 180.0);
        pointer_move(&mut app, 160.0, 90.0);
        app.mouse_up();
        assert_eq!(app.crop, Some(Crop { x: 0.0, y: 0.0, w: 160.0, h: 90.0 }));

        // Drag the body far past the corner: it keeps its size and stops
        // at the edge rather than leaving the image.
        pointer_down(&mut app, 80.0, 45.0);
        app.cursor_moved(4000.0, 4000.0);
        app.mouse_up();
        assert_eq!(app.crop, Some(Crop { x: 160.0, y: 90.0, w: 160.0, h: 90.0 }));

        // A press inside paints nothing while the marquee is up.
        pointer_down(&mut app, 250.0, 140.0);
        pointer_move(&mut app, 275.0, 145.0);
        app.mouse_up();
        assert_eq!(app.masks[0].as_ref().unwrap().revision, 0);

        let video = std::env::temp_dir().join(format!("abner-crop-{}.mp4", std::process::id()));
        app.videos[0].info.path = video.clone();
        app.key(Key::Char('s'));
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.mask_page.save.is_none()));
        assert!(app.mask_page.status.starts_with("Saved"), "{}", app.mask_page.status);
        let (mask_png, crop_png) = (mask::output_path(&video), mask::crop_output_path(&video));
        let read = |path: &PathBuf| {
            let mut reader = png::Decoder::new(std::io::BufReader::new(
                std::fs::File::open(path).unwrap(),
            ))
            .read_info()
            .unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut pixels).unwrap();
            (info.width, info.height, info.color_type)
        };
        let cut = read(&mask_png);
        assert_eq!(cut, (160, 90, png::ColorType::Grayscale));
        assert_eq!(read(&crop_png), (160, 90, png::ColorType::Rgba));
        std::fs::remove_file(mask_png).unwrap();
        std::fs::remove_file(crop_png).unwrap();

        // Hiding the marquee gives the brush back — and the mask its
        // full size, since the crop is gone with it.
        app.key(Key::Char('c'));
        assert_eq!(app.crop, None);
        pointer_down(&mut app, 160.0, 90.0);
        app.mouse_up();
        assert!(app.masks[0].as_ref().unwrap().revision > 0);
        // + and -, and [ and ], size the brush while painting.
        let brush = app.mask_page.brush_diameter;
        app.key(Key::Char('+'));
        assert!(app.mask_page.brush_diameter > brush);
        app.key(Key::Char('-'));
        assert!((app.mask_page.brush_diameter - brush).abs() < 0.01);
        app.key(Key::Char(']'));
        assert!(app.mask_page.brush_diameter > brush);
        assert!((app.speed - 1.0).abs() < 1e-9, "[ ] are not speed here");
        app.key(Key::Char('['));
        assert!((app.mask_page.brush_diameter - brush).abs() < 0.01);
        // Leaving mask mode lets the retained frames go.
        app.key(Key::Char('m'));
        assert!(app.videos.iter().all(|v| v.last_frame.is_none()));
    }

    /// The marquee's middle label: a locked preset by name, a free rect by
    /// its reduced ratio while readable, else as n.nn:1.
    #[test]
    fn crop_ratio_label_names_presets_and_reduces_free_rects() {
        assert_eq!(ratio_label(640, 360, None), "16:9");
        assert_eq!(ratio_label(1080, 1080, None), "1:1");
        assert_eq!(ratio_label(3148, 2160, None), "1.46:1");
        assert_eq!(ratio_label(1918, 1080, Some("ratio 16:9")), "16:9");
    }

    /// `A` steps the ratio presets: the marquee reshapes about its centre,
    /// a corner drag keeps the ratio, and Shift-A walks back to free.
    #[test]
    fn crop_aspect_presets_reshape_and_lock_the_marquee() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.start_crop(None);
        // 320x180 → 1:1 lands on the largest centred square.
        for _ in 0..4 { app.key(Key::Char('a')); }
        assert_eq!(ASPECTS[app.crop_page.aspect].0, "ratio 1:1");
        assert_eq!(app.crop, Some(Crop { x: 70.0, y: 0.0, w: 180.0, h: 180.0 }));
        // Drag the SE handle (screen 4·250, 40 + 4·180) in: stays square.
        pointer_down(&mut app, 250.0, 180.0);
        pointer_move(&mut app, 175.0, 115.0);
        app.mouse_up();
        let c = app.crop.unwrap();
        assert!((c.w - c.h).abs() < 1e-3 && c.w < 180.0, "{c:?}");
        // Every preset snaps to its largest fit — no ratchet from the drag.
        for _ in 0..4 { app.key(Key::Char('a')); }
        assert_eq!(ASPECTS[app.crop_page.aspect].0, "ratio 2.39:1");
        let wide = app.crop.unwrap();
        assert!((wide.w - 320.0).abs() < 1e-3 && (wide.w / wide.h - 2.39).abs() < 1e-3, "{wide:?}");
        // On to free: the rect stays, the lock goes; Shift-A walks back.
        app.key(Key::Char('a'));
        assert_eq!(app.crop_page.aspect, 0);
        assert_eq!(app.crop, Some(wide));
        app.key(Key::Char('A'));
        assert_eq!(ASPECTS[app.crop_page.aspect].0, "ratio 2.39:1");
    }

    /// The canvas's ratio buttons: one per preset on the canvas's bottom
    /// edge, a click snaps the marquee and locks it, Custom unlocks.
    #[test]
    fn crop_ratio_buttons_snap_and_lock_the_marquee() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(app.aspect_buttons().is_empty(), "no marquee, no buttons");
        app.start_crop(None);
        let buttons = app.aspect_buttons();
        let labels: Vec<_> = buttons.iter().map(|b| b.label.clone()).collect();
        assert_eq!(labels, ["Custom", "16:9", "3:2", "4:3", "1:1", "3:4", "2:3", "9:16", "2.39:1"]);
        let cv = app.canvas();
        assert!(buttons.iter().all(|b| b.r.x >= cv.x && b.r.x + b.r.w <= cv.x + cv.w
            && b.r.y + b.r.h <= cv.y + cv.h), "inside the canvas");
        assert!(buttons[0].selected);
        let press = |app: &mut App, label: &str| {
            let b = app.aspect_buttons().into_iter().find(|b| b.label == label).unwrap();
            app.mouse_down(b.r.x + b.r.w / 2.0, b.r.y + b.r.h / 2.0);
            app.mouse_up();
        };
        press(&mut app, "2:3");
        assert_eq!(app.crop, Some(Crop { x: 100.0, y: 0.0, w: 120.0, h: 180.0 }));
        assert!(app.crop_page.drag.is_none(), "a button press never grabs the marquee");
        assert!(app.aspect_buttons().iter().any(|b| b.label == "2:3" && b.selected));
        press(&mut app, "Custom");
        assert_eq!(app.crop_page.aspect, 0);
        assert_eq!(app.crop, Some(Crop { x: 100.0, y: 0.0, w: 120.0, h: 180.0 }));
        app.key(Key::Char('c'));
        assert!(app.aspect_buttons().is_empty());
    }

    /// `E` with the marquee up re-encodes the whole clip, cut to it, as
    /// ProRes 422 Proxy beside the source — odd sides floored to even.
    #[test]
    fn crop_export_writes_a_prores_proxy_at_the_marquee_size() {
        let Some(clip) = test_clip() else { return };
        let dir = std::env::temp_dir().join(format!("abner-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("clip.mp4");
        std::fs::copy(&clip, &source).unwrap();
        let mut app = mk_app(&source, 1);
        app.start_crop(Some([10.0, 20.0, 101.0, 61.0]));
        assert!(app.crop.is_some());
        app.key(Key::Char('e'));
        assert!(app.crop_page.export.is_some());
        assert!(tick_until(&mut app, Duration::from_secs(30), |a| a.crop_page.export.is_none()));
        assert!(app.mask_page.status.starts_with("Exported"), "{}", app.mask_page.status);
        let out = mask::crop_video_path(&source);
        assert_eq!(out, dir.join("clip.crop.mov"));
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries",
                   "stream=codec_name,profile,width,height", "-of", "csv=p=0"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "prores,Proxy,100,60");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn test_clip() -> Option<PathBuf> {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg not on PATH");
            return None;
        }
        let dir = std::env::temp_dir().join("abner_app_test");
        let _ = std::fs::create_dir_all(&dir);
        let clip = dir.join("step.mp4");
        if !clip.exists() {
            // Tests run in parallel and share this file: write it under a
            // name of this process and thread, then rename it into place, so
            // no test opens a clip another is still writing.
            let tmp = dir.join(format!("step.{}.{:?}.mp4", std::process::id(), std::thread::current().id()));
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg("testsrc2=duration=4:size=320x180:rate=30")
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30"])
                .arg(&tmp)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "failed to generate test clip");
            std::fs::rename(&tmp, &clip).expect("failed to place test clip");
        }
        Some(clip)
    }

    fn mk_video(clip: &std::path::Path) -> Video {
        let info = probe::probe(clip).expect("probe");
        let player = crate::player::Player::spawn(
            clip,
            info.width,
            info.height,
            probe::vt_accel(&info.codec),
            info.rotation,
            crate::config::Config::default().frame_cache_bytes(),
        )
        .expect("spawn");
        Video { spatial_id: crate::spatial::next_source_id(), input_crop: None, linked_copy: false, info, player, shown_pts: 0.0, delivered: false, pending: false, seeking: false, stale: false, seek_sent: std::time::Instant::now(), last_frame: None }
    }

    /// A playing app: most tests drive the clock, so they opt out of the
    /// paused-on-open default (`opened_clips_sit_paused_on_their_first_frame`
    /// covers that).
    fn mk_app(clip: &std::path::Path, n: usize) -> App {
        let mut cfg = crate::config::Config::default();
        cfg.playback.start_paused = false;
        App::new((0..n).map(|_| mk_video(clip)).collect(), &cfg)
    }

    #[test]
    fn recent_resume_restores_the_displayed_frame_source_and_page() {
        let Some(clip) = test_clip() else { return };
        let mut first = mk_app(&clip, 2);
        // Distinguish the two source slots while using the same synthetic media.
        first.videos[0].info.path = clip.with_file_name("other.mp4");
        first.select(1);
        first.select_workspace_mode(WorkspacePage::Timeline);
        first.playing = false;
        first.seek_all(46. / 30., true);
        assert!(tick_until(&mut first, Duration::from_secs(5), |a| a.videos[1].delivered));
        let shown = first.videos[1].shown_pts;
        assert!((shown - 46. / 30.).abs() < 1e-6);
        first.t += 0.012;
        first.close_active();
        let state = first.take_cmds().into_iter().find_map(|cmd| match cmd {
            Cmd::SaveResume(_, state) => Some(state),
            _ => None,
        }).unwrap();
        assert_eq!(state.position, shown);
        assert_eq!(state.page, WorkspacePage::Timeline);

        for page in WorkspacePage::ORDER {
            let mut reopened = mk_app(&clip, 2);
            reopened.videos[0].info.path = first.videos[0].info.path.clone();
            reopened.restore_resume(recent::Resume { page, ..state.clone() });
            assert_eq!(reopened.active, 1);
            assert_eq!(reopened.workspace_mode(), page);
            assert!(!reopened.playing);
            assert!(tick_until(&mut reopened, Duration::from_secs(5), |a| a.videos[1].shown_pts == shown),
                "failed to land on the saved frame on {page:?}");
        }
    }

    /// Opening files never starts playback: the clip shows its first frame
    /// and the clock holds at 0 until Space — at startup and on a drop.
    #[test]
    fn opened_clips_sit_paused_on_their_first_frame() {
        let Some(clip) = test_clip() else { return };
        let cfg = crate::config::Config::default();
        let mut app = App::new(vec![mk_video(&clip)], &cfg);
        assert!(!app.playing, "startup clips must open paused");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos[0].delivered));
        for _ in 0..30 {
            app.tick(0.016, (1280.0, 800.0), 2.0);
        }
        assert_eq!(app.t, 0.0, "the clock advanced while paused");

        app.playing = true;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t > 0.1));
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(!app.playing, "a dropped clip must not resume playback");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        assert_eq!(app.t, 0.0);
    }

    /// A chapter added BEFORE an existing one (+ at 2.3 s, scrub back to
    /// 1 s, + again) is numbered and titled by position, and both its
    /// inspector row and its timeline flag take the playhead to its start.
    /// Many chapters scroll: the wheel moves the page, a click inside it
    /// does not move it, and playback brings an off-page chapter back.
    #[test]
    fn chapters_added_out_of_order_click_through_and_the_list_scrolls() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        // 230+ ticks of 10 ms, each sleeping 5 ms: about 1.5 s alone, but a
        // loaded CI runner (the whole suite on three cores) can take several
        // times that, so give it room.
        assert!(tick_until(&mut app, Duration::from_secs(20), |a| a.t > 2.3));
        app.key(Key::Space);
        app.cut_tab = 0;
        for _ in 0..3 { app.tick(0.0, (1280.0, 800.0), 2.0); }
        let side = app.cut_side();
        let add = |app: &mut App| { app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0); app.mouse_up(); };
        let page_of = |rows: &[(RectPx, usize)]| rows.iter().map(|(r, i)| (r.y, *i)).collect::<Vec<_>>();
        let page = |app: &App| page_of(&app.cut_chapter_rows());
        add(&mut app);
        let late = app.cut.as_ref().unwrap().chapters[0].start;
        let grid = late * 30.0;
        assert!((grid - grid.round()).abs() < 1e-3, "a chapter starts on a frame, not between two: {late}");

        // Scrub back before it and add another.
        let lane = app.cut_lanes().video;
        let x = { let c = app.cut.as_ref().unwrap(); lane.x + ((1.0 - c.t0) * c.pps) as f32 };
        app.begin_cut_scrub(); app.cut_drag_to(x); app.mouse_up();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight()));
        add(&mut app);
        let cut = app.cut.as_ref().unwrap();
        assert_eq!(cut.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Chapter 1", "Chapter 2"]);
        assert_eq!(cut.status, format!("Chapter 1 added at {}", fmt_hms(1.0)));

        // Each row goes to its own chapter and stays lit and in place.
        for _ in 0..2 {
            for want in [0, 1, 0] {
                let rows = app.cut_chapter_rows();
                let (r, idx) = rows.iter().copied().find(|(_, i)| *i == want).unwrap();
                app.mouse_down(r.x + 20.0, r.y + 10.0); app.mouse_up();
                assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
                let start = app.cut.as_ref().unwrap().chapters[idx].start;
                assert!((app.t - start).abs() < 1e-3, "row {idx}: t = {} for a chapter at {start}", app.t);
                assert_eq!(app.chapter_current(), Some(idx));
                assert_eq!(page(&app), page_of(&rows), "the list must not move under the pointer");
            }
        }
        // The timeline's flags are click targets too.
        let flags = app.cut_lanes().chapters.expect("a chapter row");
        for idx in [1, 0] {
            let start = app.cut.as_ref().unwrap().chapters[idx].start;
            let fx = { let c = app.cut.as_ref().unwrap(); lane.x + ((start - c.t0) * c.pps) as f32 };
            app.mouse_down(fx + 12.0, flags.y + flags.h / 2.0); app.mouse_up();
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
            assert!((app.t - start).abs() < 1e-3, "flag {idx}: t = {} for a chapter at {start}", app.t);
        }

        // Thirty chapters: more than a page.
        let cut = app.cut.as_mut().unwrap();
        cut.chapters.clear();
        // Closer than `+` allows, to fit a short clip: set them directly.
        cut.chapters = (0..30).map(|i| crate::cut::Chapter { start: i as f64 * 4.0 / 30.0, title: format!("Chapter {}", i + 1), uid: None }).collect();
        let n = app.cut.as_ref().unwrap().chapters.len();
        assert_eq!(n, 30);
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight()));
        for thumbs in [false, true] {
            app.timeline.thumbs = thumbs;
            app.timeline.chapter_first = 0;
            let (fit, step) = app.chapter_page();
            assert!(fit > 0 && fit < n, "the test window shows part of the list ({fit} of {n})");
            assert!(app.chapter_scrollbar().is_some());
            let body = app.cut_side().body;
            app.cursor = (body.x + 20.0, body.y + 20.0);
            let scale = app.cut.as_ref().unwrap().pps;
            app.scroll(0.0, -CHAPTER_WHEEL_PX * 2.0);
            assert_eq!(app.cut_chapter_rows()[0].1, 2 * step, "two rows down");
            assert_eq!(app.cut.as_ref().unwrap().pps, scale, "the wheel scrolls the list, not the timeline");
            app.scroll(0.0, -100000.0);
            let rows = app.cut_chapter_rows();
            assert_eq!(rows.last().unwrap().1, n - 1, "scrolled to the end");
            assert!(rows.iter().all(|(r, _)| r.y + r.h <= body.y + body.h + 0.5), "rows stay inside the body");
            app.scroll(0.0, 100000.0);
            assert_eq!(app.cut_chapter_rows()[0].1, 0, "and back to the top");
        }
        app.timeline.thumbs = false;
        // Scrolled away, a click on a row keeps the page; playback reaching
        // a chapter off the page brings it back.
        app.scroll(0.0, -100000.0);
        let rows = app.cut_chapter_rows();
        let (r, idx) = rows[1];
        app.mouse_down(r.x + 20.0, r.y + 10.0); app.mouse_up();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
        assert_eq!(app.chapter_current(), Some(idx));
        assert_eq!(page(&app), page_of(&rows));
        app.seek_all(0.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)));
        assert!(app.cut_chapter_rows().iter().any(|(_, i)| *i == 0), "the current chapter came back into view");
    }

    /// Tick until a condition holds (real decode runs behind this).
    fn tick_until(app: &mut App, within: Duration, cond: impl Fn(&App) -> bool) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            let _ = app.tick(0.010, (1280.0, 800.0), 2.0);
            if cond(app) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }


    /// Dropped clips fill slots in order: one file lands in A and plays
    /// on its own, a second makes the pair (both back at 0), and a
    /// further drop appends C. Whatever the
    /// route in, every stream must come back to the same instant — a
    /// stream that kept its old position would be silently unsynced.
    #[test]
    fn dropped_clips_fill_slots_in_order_and_stay_synced() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 0);
        assert!(!app.ready(), "no clips is the launch window");

        // The launch window draws with nothing loaded (no uploads).
        assert!(app.tick(0.016, (1280.0, 800.0), 2.0).uploads.is_empty());

        // One clip: slot A holds it and it plays — in any view mode, since
        // a lone clip has nothing to be compared against.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 1);
        assert!(app.ready(), "one clip is enough to play");
        app.mode = Mode::Delta;
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "a lone clip never started playing"
        );
        app.mode = Mode::Overlay;

        // A second clip makes the pair, and the clock rewinds for it.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.t, 0.0);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "playback never started after the pair completed"
        );

        // A third dropped onto the running pair appends, and the clock
        // goes back to 0 so the newcomer is locked to the other two.
        app.add_videos(vec![mk_video(&clip)], false);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.t, 0.0, "an added stream must rewind everyone");
        assert!(!app.started);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.3),
            "playback never resumed after the append"
        );
        let pts: Vec<f64> = app.videos.iter().map(|v| v.shown_pts).collect();
        let spread = pts.iter().cloned().fold(f64::MIN, f64::max)
            - pts.iter().cloned().fold(f64::MAX, f64::min);
        assert!(spread < 1.5 / app.fps, "streams drifted after an append: {pts:?}");

        // Opening new files retains the existing sources and focuses the arrivals.
        app.add_videos(vec![mk_video(&clip), mk_video(&clip)], true);
        assert_eq!(app.videos.len(), 5, "existing sources remain loaded");
        assert_eq!(app.active, 3);
        assert_eq!(app.t, 0.0);
    }

    /// ⌘W closes the focused clip: survivors keep playing in sync from
    /// the same moment, and closing the last returns to the launch window.
    /// Cut mode end to end on a real clip: T opens the timeline on the
    /// focused clip, I/O snap to the scanned keyframes, X removes the
    /// range, playback jumps over it, ⌘Z restores it, and the shell's
    /// rectangles never overlap the canvas.
    /// The inspector: icon tabs, the list / thumbnail toggle, chapter rows
    /// that seek, and a removed clip that selects itself for X to restore.
    #[test]
    fn keyframe_buttons_are_dead_on_all_intra_clips() {
        // ProRes: every frame is a keyframe, so a keyframe step would be a
        // frame step. The buttons dim, say why, and don't move the playhead.
        let Some(_) = test_clip() else { return };
        let clip = std::env::temp_dir().join("abner_app_test").join("intra.mov");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=2:size=320x180:rate=30"])
                .args(["-c:v", "prores_ks", "-profile:v", "0"]).arg(&clip)
                .status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the ProRes clip");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.playing = false;
        assert!(app.cut.as_ref().unwrap().all_intra());
        app.seek_all(1.0, true);
        tick_until(&mut app, Duration::from_secs(3), |a| !a.seek_in_flight() && a.queued_seek.is_none());
        for dir in [1, -1] {
            let c = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::Keyframe(d)) if d == dir)).expect("button");
            assert_eq!(c.label, "Every frame is a keyframe");
            let before = app.t;
            app.mouse_down(c.r.x + c.r.w / 2.0, c.r.y + c.r.h / 2.0);
            app.mouse_up();
            assert_eq!(app.t, before, "a dead keyframe button moved the playhead");
        }
    }

    #[test]
    fn cut_inspector_tabs_toggle_chapters_seek_and_ghosts_select() {
        let Some(base) = test_clip() else { return };
        let dir = std::env::temp_dir().join("abner_app_test");
        let clip = dir.join("chapters.mp4");
        if !clip.exists() {
            let meta = dir.join("chapters.ffmeta");
            std::fs::write(&meta, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=One\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=4000\ntitle=Two\n").unwrap();
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-i"]).arg(&base).arg("-i").arg(&meta)
                .args(["-map_metadata", "1", "-c", "copy"]).arg(&clip).status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the chaptered clip");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 2);
        assert!(!app.cut.as_ref().unwrap().facts.chips.is_empty(), "the stream chips never arrived");

        // The inspector opens on Info; the chapters tab is the first icon.
        assert_eq!(app.cut_tab, 1);
        let side = app.cut_side();
        app.mouse_down(side.tab[0].x + 4.0, side.tab[0].y + 4.0);
        app.mouse_up();
        // Chapter rows seek to their chapter.
        assert_eq!(app.cut_tab, 0);
        let rows = app.cut_chapter_rows();
        assert_eq!(rows.len(), 2);
        let r = rows[1].0;
        app.mouse_down(r.x + 20.0, r.y + 10.0);
        app.mouse_up();
        assert!((app.t - 1.5).abs() < 0.1, "chapter two starts at 1.5 s, t = {}", app.t);

        // Chapters remain in the inspector; the transport has five controls.
        assert_eq!(app.controls().iter().filter(|c| matches!(c.action,
            Action::Cut(CutAction::Play | CutAction::Step(_) | CutAction::Keyframe(_)))).count(), 5);
        let original_vp = app.vp;
        for width in [720.0, 900.0, 1440.0] {
            app.vp = (width, 800.0);
            let controls: Vec<_> = app.controls().into_iter().filter(|c| matches!(c.action,
                Action::Cut(a) if a != CutAction::Export)).collect();
            for (i, c) in controls.iter().enumerate() {
                assert!(c.r.x >= 0.0 && c.r.x + c.r.w <= width, "toolbar overflow: {}", c.label);
                for other in &controls[i + 1..] {
                    assert!(c.r.x + c.r.w <= other.r.x || other.r.x + other.r.w <= c.r.x
                        || c.r.y + c.r.h <= other.r.y || other.r.y + other.r.h <= c.r.y,
                        "overlapping toolbar controls: {} / {}", c.label, other.label);
                }
            }
            // Steps, clock, split tool, then zoom and the snap switch at the end.
            assert!(app.cut_clock_x() < app.cut_tools_x());
            assert!(app.cut_tools_x() + 32.0 <= app.cut_snap_rect().x);
        }
        app.vp = original_vp;
        let press = |app: &mut App, want: CutAction| {
            let r = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(a) if a == want)).expect("button").r;
            app.mouse_down(r.x + r.w / 2.0, r.y + r.h / 2.0);
            app.mouse_up();
        };
        app.seek_all(0.2, true);
        app.key(Key::Char('}'));
        assert!((app.t - 1.5).abs() < 0.05, "next chapter, t = {}", app.t);
        app.seek_all(1.6, true);
        app.key(Key::Char('{'));
        assert!(app.t < 0.05, "just inside chapter two, back goes to chapter one, t = {}", app.t);
        press(&mut app, CutAction::Keyframe(1));
        assert!((app.t - 1.0).abs() < 0.05, "next keyframe, t = {}", app.t);
        press(&mut app, CutAction::Keyframe(-1));
        assert!(app.t < 0.05, "previous keyframe, t = {}", app.t);
        assert!(!app.playing);

        assert_eq!(app.controls().iter().filter(|c| matches!(c.action,
            Action::Cut(CutAction::Split | CutAction::ToggleSplit))).count(), 2,
            "the footer's one-shot Split complements the persistent split tool");
        // The toolbar arms the tool; clicking uses its preview and shares undo.
        app.seek_all(1.0, true);
        press(&mut app, CutAction::ToggleSplit);
        assert!(app.split_tool);
        assert!(app.cut.as_ref().unwrap().splits().is_empty());
        let lane = app.cut_lanes().video;
        let x = lane.x + ((1.0 - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.mouse_down(x, lane.y + lane.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0]);
        press(&mut app, CutAction::ToggleSplit);
        assert!(!app.split_tool);
        assert!(app.edit_history().undo && !app.edit_history().redo);
        app.menu(crate::open::MenuAction::Undo);
        assert!(app.cut.as_ref().unwrap().splits().is_empty());
        let splits: Vec<_> = app.controls().into_iter().filter(|c| matches!(c.action, Action::Cut(CutAction::Split))).collect();
        assert_eq!(splits.len(), 1, "only the footer carries a one-shot Split");
        let footer = splits.iter().find(|c| c.r.y >= app.vp.1 - CUT_STATUS_H).unwrap();
        assert_eq!(footer.label, "Split");
        assert_eq!(footer.hint, "S");
        assert_eq!(footer.r.h, 28.0);
        assert_eq!(footer.r.x, 32.0);
        assert_eq!(footer.r.y - (app.vp.1 - CUT_STATUS_H), 5.0);
        assert_eq!(app.vp.1 - footer.r.y - footer.r.h, 5.0);
        let join = app.cut_footer_join();
        assert_eq!(join.x - footer.r.x - footer.r.w, FOOTER_GAP);
        let frame = app.tick(0.0, app.vp, 2.0);
        let footer_y = app.vp.1 - CUT_STATUS_H;
        let background = frame.items.iter().rposition(|item| matches!(item, Item::Rect(r)
            if r.r.y == footer_y && r.r.h == CUT_STATUS_H)).unwrap();
        let split_button = frame.items.iter().rposition(|item| matches!(item, Item::FooterSplit(r) if r.y == footer.r.y && r.x == footer.r.x)).unwrap();
        assert!(split_button > background, "the footer must be painted before its button");
        let footer_text: Vec<_> = frame.items.iter().filter_map(|item| match item {
            Item::Text(t) if t.y >= footer_y => Some(t.text.as_str()),
            Item::Label(t) if t.rect.y >= footer_y && !matches!(t.string.as_str(), "􀤂" | "􀆿") => Some(t.string.as_str()), _ => None,
        }).collect();
        assert_eq!(footer_text[..4], ["Join", "J", "Delete", "Repair GOPs"]);
        assert!(!footer_text.contains(&"Save"), "Timeline changes the source only through File > Save In Place");
        assert!(!footer_text.contains(&"Export"));
        assert!(footer_text.contains(&"Fullscreen"));
        app.mouse_down(join.x + join.w / 2.0, join.y + join.h / 2.0);
        app.mouse_up();
        app.key(Key::Char('j'));
        assert!(app.cut.as_ref().unwrap().splits().is_empty(), "Join is disabled");
        app.mouse_down(footer.r.x + footer.r.w / 2.0, footer.r.y + footer.r.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0]);
        app.cut_action(CutAction::Undo);

        // The time display changes representation without seeking or playing.
        let time = app.t;
        press(&mut app, CutAction::TimeDisplay(true));
        assert!(app.timeline.frames);
        assert_eq!(app.t, time);
        assert!(!app.playing);
        app.key(Key::Char('`'));
        assert!(!app.timeline.frames);

        // `+` starts a chapter at the playhead; a second press there is refused.
        app.seek_all(3.0, true);
        let side = app.cut_side();
        app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 3);
        assert_eq!(app.cut.as_ref().unwrap().chapters[2].start, 3.0);
        app.mouse_down(side.add_btn.x + 4.0, side.add_btn.y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().chapters.len(), 3, "no second chapter on the same spot");

        // The toggle swaps the list for thumbnail cards (two columns).
        let side = app.cut_side();
        app.mouse_down(side.grid_btn.x + 4.0, side.grid_btn.y + 4.0);
        app.mouse_up();
        assert!(app.timeline.thumbs);
        let cards = app.cut_chapter_rows();
        assert_eq!(cards.len(), 3);
        assert!(cards[0].0.y == cards[1].0.y && cards[1].0.x > cards[0].0.x, "cards sit side by side");
        // Each card fetches its chapter's first frame into the poster atlas.
        let keys: Vec<i64> = app.cut.as_ref().unwrap().chapters.iter().map(|c| (c.start * 1000.0).round() as i64).collect();
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| keys.iter().all(|k| a.cut_thumb.slot_of(*k).is_some())),
            "every chapter card gets its frame");
        app.mouse_down(side.list_btn.x + 4.0, side.list_btn.y + 4.0);
        app.mouse_up();
        assert!(!app.timeline.thumbs);

        // The streams tab replaces the chapter rows.
        let side = app.cut_side();
        app.mouse_down(side.tab[3].x + 4.0, side.tab[3].y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut_tab, 1);
        assert!(app.cut_chapter_rows().is_empty());
        app.cursor = (side.body.x + 20.0, side.body.y + 20.0);
        let timeline_scale = app.cut.as_ref().unwrap().pps;
        app.scroll(0.0, -10000.0);
        assert_eq!(app.info_scroll, app.info_scroll_max());
        assert_eq!(app.cut.as_ref().unwrap().pps, timeline_scale);
        app.scroll(0.0, 10000.0);
        assert_eq!(app.info_scroll, 0.0);
        for tab in [2, 3] {
            app.mouse_down(side.tab[tab - 1].x + 4.0, side.tab[tab - 1].y + 4.0);
            app.mouse_up();
            assert_eq!(app.cut_tab, tab);
            assert!(app.cut_chapter_rows().is_empty());
        }
        assert!(!app.cut_detail_rows().is_empty(), "segments tab contains the kept range");
        let side = app.cut_side();
        app.mouse_down(side.tab[0].x + 4.0, side.tab[0].y + 4.0);
        app.mouse_up();
        assert_eq!(app.cut_tab, 0);

        // A click on a picture clip picks it (the outline); elsewhere lets go; Esc clears.
        let v = app.cut_lanes().video;
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, false)]);
        let r = app.cut_lanes().ruler;
        app.mouse_down(v.x + v.w * 0.1, r.y + 4.0);
        app.mouse_up();
        assert!(app.cut_picks.is_empty());
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        assert!(!app.cut_picks.is_empty());
        app.key(Key::Escape);
        assert!(app.cut_picks.is_empty() && app.cut_mode, "Esc lets go of the pick before it leaves Cut mode");

        // Backspace removes the clip under the playhead, clears the pick, and is undoable.
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)], "repeat must not restore a deleted piece");
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
        // The footer's Delete acts on the picks.
        let delete = app.cut_footer_delete();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "Delete with nothing picked");
        app.mouse_down(v.x + v.w * 0.1, v.y + 10.0);
        app.mouse_up();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
        assert!(!app.controls().iter().any(|c| matches!(c.action, Action::Cut(CutAction::Apply))),
            "the transport no longer carries Cut / Delete");

        // Removed material leaves nothing on the lanes to click: the clip
        // after a cut sits against the one before it.
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        app.key(Key::Char('x'));
        let v = app.cut_lanes().video;
        app.mouse_down(v.x + v.w * 0.375, v.y + 10.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 4.0, false)], "the clip after the cut is where the cut was");
        assert!((app.t - 2.5).abs() < 0.1, "{}", app.t);
    }

    #[test]
    fn processor_scrub_release_supersedes_old_decode_and_skips_hidden_sources() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 800.0);
        let viewport = PageViewport::new(vp, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.activate(Action::Tool(WorkspacePage::Process));
        app.playing = false;
        app.tick(0.0, vp, 1.0);
        // Use the seekbar's drawn track so the gesture exercises real hit testing.
        let frame = app.tick(0.0, vp, 1.0);
        let track = frame.items.iter().rev().find_map(|item| match item {
            Item::Rect(r) if r.r.h == 8.0 && r.r.w > 100.0
                && r.r.x > crate::processor_gui::Panel::default().viewer(viewport).x
                && r.r.y > crate::processor_gui::Panel::default().viewer(viewport).y
                    + crate::processor_gui::Panel::default().viewer(viewport).h => Some(r.r),
            _ => None,
        }).expect("processor seek track");
        app.mouse_down(track.x + track.w * 0.3, track.y);
        assert!(app.videos[app.active].seeking);
        let sent = app.videos[app.active].seek_sent;
        app.cursor_moved(track.x + track.w * 0.3, track.y);
        assert_eq!(app.videos[app.active].seek_sent, sent);
        assert!(app.queued_seek.is_none(), "same-frame pointer motion adds no work");
        assert!(app.videos.iter().enumerate().all(|(i, v)| i == app.active || v.stale));
        for fraction in [0.8, 0.2, 0.9, 0.6] {
            app.cursor_moved(track.x + track.w * fraction, track.y);
        }
        assert!(app.queued_seek.is_some());
        let target = app.t;
        app.mouse_up();
        assert!(app.queued_seek.is_none(), "release sends the final target without waiting for old decode");
        assert_eq!(app.t, target);
        assert!(!app.adopt_seek);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.videos[a.active].pending));
        assert!((app.videos[app.active].shown_pts - target).abs() < 1.0 / app.fps);
        assert_eq!(app.t, target, "the final pointer position owns the clock");
    }

    #[test]
    fn processor_drag_shows_landings_and_settles_without_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 800.0);
        // Six resident frames make distant targets cold even for this small fixture.
        let info = &app.videos[0].info;
        app.videos[0].player = Player::spawn(&clip, info.width, info.height,
            probe::vt_accel(&info.codec), info.rotation, 0).unwrap();
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.activate(Action::Tool(WorkspacePage::Process));
        app.playing = false;
        let frame = app.tick(0.0, vp, 1.0);
        let canvas = crate::processor_gui::Panel::default().viewer(PageViewport::new(vp, true));
        let track = frame.items.iter().rev().find_map(|item| match item {
            Item::Rect(r) if r.r.h == 8.0 && r.r.w > 100.0
                && r.r.x > canvas.x && r.r.y > canvas.y + canvas.h => Some(r.r),
            _ => None,
        }).unwrap();
        app.mouse_down(track.x + track.w * 0.3, track.y);
        // Let this exact landing finish, but do not tick/drain it yet.
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.videos[0].player.buffered() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.videos[0].player.buffered() > 0);
        app.cursor_moved(track.x + track.w * 0.8, track.y);
        assert!(app.queued_seek.is_some());
        let target = app.t;
        let frame = app.tick(0.0, vp, 1.0);
        assert!(frame.uploads.iter().any(|u| u.idx == 0), "completed frames remain visible during a drag");
        assert_eq!(app.t, target, "an intermediate landing cannot move the playhead");
        assert!(app.queued_seek.is_none(), "decoder follows the newest target after a landing");

        // Simulate a slow obsolete seek that cannot land. Holding the pointer
        // still must cancel it without a mouse-up or a decoder completion.
        app.dispatch_seek(10.0, true);
        app.cursor_moved(track.x + track.w * 0.6, track.y);
        assert!(app.queued_seek.is_some());
        let target = app.t;
        let frame = app.tick(0.0, vp, 1.0);
        assert!(app.queued_seek.is_some());
        assert!(frame.redraw_at.is_some_and(|at| at <= app.processor_scrub_changed + PROCESSOR_SCRUB_DWELL));
        app.processor_scrub_changed = Instant::now() - PROCESSOR_SCRUB_DWELL;
        app.tick(0.0, vp, 1.0);
        assert!(app.queued_seek.is_none(), "dwell dispatches without waiting for the old decoder");
        assert!(app.processors.scrubbing(), "mouse button is still held");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.videos[0].pending));
        assert!((app.videos[0].shown_pts - target).abs() < 1.0 / app.fps);
        assert_eq!(app.t, target);
        // Return to the same cached source frame from a different playhead:
        // a warm target must bypass the cold seek's coalescing delay. The
        // scrub asks the cache for half a frame before the frame
        // (`source_seek`), which is resident once the landing's rewind window
        // has converted, after the landing itself: wait for it. The obsolete
        // seek is only marked in flight, not sent: a real one sets the reader
        // decoding toward it, and with six frames resident it can evict the
        // frame this returns to first. Both made this step racy.
        let source = app.processors.source_seek(target);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.videos[0].player.seek_cached(source) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.videos[0].player.seek_cached(source), "the frame and the one before it are resident");
        app.videos[0].seeking = true;
        app.videos[0].seek_sent = Instant::now();
        assert!(app.seek_in_flight());
        app.t = 0.0;
        app.cursor_moved(track.x + track.w * 0.6, track.y);
        assert!(app.queued_seek.is_none(), "resident target bypasses the obsolete seek immediately");
        app.mouse_up();
    }

    /// U undoes like ⌘Z, and a two-finger swipe over the timeline zooms about the pointer
    /// (up in, down out) while a sideways swipe pans.
    /// Seeks sent while one is still landing are held back and coalesced:
    /// the clock takes the newest target at once, the players hear about
    /// it once the earlier seek has delivered, and a scrub release lands
    /// the exact frame.
    #[test]
    fn seeks_coalesce_while_one_is_in_flight() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.seek_all(1.0, true);
        assert!(app.videos.iter().all(|v| v.seeking));
        app.seek_all(1.4, true);
        app.seek_all(1.8, true);
        assert_eq!(app.queued_seek, Some((1.8, true)), "newest target waits");
        assert_eq!(app.t, 1.8, "the clock moves at once");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.queued_seek.is_some() && std::time::Instant::now() < deadline {
            let frame = app.tick(0.016, vp, 1.0);
            assert!(frame.uploads.is_empty(), "superseded seek must not flash an intermediate frame");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.queued_seek.is_none(), "the queued seek dispatches once the first lands");
        while app.seek_in_flight() && std::time::Instant::now() < deadline {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for v in &app.videos {
            assert!((v.shown_pts - 1.8).abs() < 0.05, "stream shows {:.3}, wanted 1.8", v.shown_pts);
        }

        // A seek-bar press is an exact seek on the frame grid; the clock
        // stays where the pointer put it, and every stream lands on it.
        app.show_ui = true;
        app.tick(0.016, vp, 1.0);
        let s = app.seek_rect(vp);
        app.mouse_down(s.x + s.w * 0.5, s.y + s.h / 2.0);
        assert!(app.scrubbing);
        let want = app.quantize(0.5 * (app.wrap - 0.05));
        assert!((app.t - want).abs() < 1e-9, "scrub target is on the frame grid: {} vs {want}", app.t);
        assert!(app.queued_seek.is_none() && app.videos.iter().all(|v| v.seeking), "press: one seek, sent at once");
        app.mouse_up();
        assert!(app.queued_seek.is_none(), "release sends nothing new");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (app.queued_seek.is_some() || app.seek_in_flight()) && std::time::Instant::now() < deadline {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!((app.t - want).abs() < 1e-9, "the decoder never moves a pointer-owned clock");
        for v in &app.videos {
            assert!((v.shown_pts - want).abs() < 1.0 / 30.0, "every stream shows the requested frame: {} vs {want}", v.shown_pts);
        }
    }

    /// The timeline shows one clip, so a timeline seek decodes one stream;
    /// the others catch up with the clock when they are shown again.
    #[test]
    fn timeline_seeks_only_the_shown_clip() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        assert!(app.cut_mode);
        app.tick(0.016, vp, 1.0);
        app.seek_all(2.0, true);
        assert!(app.videos[0].seeking, "the shown clip seeks");
        assert!(app.videos[1].stale && !app.videos[1].seeking, "the hidden clip does not");
        let settle = |app: &mut App| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while (app.queued_seek.is_some() || app.seek_in_flight()
                || app.videos.iter().enumerate().any(|(i, v)| app.on_screen(i) && v.stale))
                && std::time::Instant::now() < deadline
            {
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        settle(&mut app);
        assert!((app.videos[0].shown_pts - 2.0).abs() < 1.0 / 30.0);
        app.set_cut_mode(false);
        settle(&mut app);
        app.tick(0.016, vp, 1.0);
        for v in &app.videos {
            assert!(!v.stale);
            assert!((v.shown_pts - app.t).abs() < 1.0 / 30.0, "stream shows {:.3}, clock {:.3}", v.shown_pts, app.t);
        }
    }

    /// A timeline click that wobbles a pixel is one seek, not a second
    /// cold seek queued behind the first; a real drag still scrubs.
    #[test]
    fn timeline_click_jitter_sends_one_seek() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        app.tick(0.016, vp, 1.0);
        let lane = app.cut_lanes().video;
        let x = lane.x + lane.w * 0.6;
        app.begin_cut_scrub();
        app.cut_drag_to(x);
        let pressed = app.t;
        assert!(app.videos[0].seeking, "the press seeks at once");
        app.cut_drag_to(x + 2.0);
        app.cut_drag_to(x - 1.5);
        assert_eq!(app.t, pressed, "jitter keeps the press's target");
        assert!(app.queued_seek.is_none(), "jitter queues nothing");
        app.cut_drag_to(x + 40.0);
        assert!(app.t > pressed, "a drag past the slop scrubs");
        let dragged = app.t;
        app.cut_drag_to(x + 41.0);
        assert!(app.t > dragged, "and keeps scrubbing without a dead zone");
        app.mouse_up();
    }

    /// Trimming a clip's right edge shows that clip's last frame as the edge
    /// moves — while the pointer is still moving, not once it rests — and
    /// leaves the playhead on it; a left edge shows the clip's first frame.
    #[test]
    fn right_edge_drag_previews_the_last_kept_frame() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.set_cut_mode(true);
        let settle = |app: &mut App| for _ in 0..40 {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        settle(&mut app);
        let lane = app.cut_lanes().video;
        let (dur, pps, t0) = { let c = app.cut.as_mut().unwrap(); c.snap = Snap::Frame; (c.duration, c.pps, c.t0) };
        let frame = 1.0 / app.fps;
        let x_of = |t: f64| lane.x + ((t - t0) * pps) as f32;
        let y = lane.y + lane.h / 2.0;
        let drag = |app: &mut App, from: f64, to: f64| {
            app.cursor_moved(x_of(from) - 3.0, y);
            app.mouse_down(x_of(from) - 3.0, y);
            assert!(matches!(app.cut_drag, Some(CutDrag::Edge(_))));
            for k in 1..=30 {
                app.cursor_moved(x_of(from + (to - from) * k as f64 / 30.0), y);
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        };
        // The clip's own end, pulled in to 60% of the clip.
        let to = dur * 0.6;
        drag(&mut app, dur, to);
        let shown = app.videos[0].shown_pts;
        assert!(shown > 0.5 && shown < dur - 0.2, "the picture follows the moving edge, shown {shown:.3}");
        app.mouse_released();
        settle(&mut app);
        let end = app.cut.as_ref().unwrap().keeps()[0].1;
        assert!((end - to).abs() < frame, "the edge is where it was dropped");
        assert!((app.t - (end - frame)).abs() < 1e-3, "the playhead is on the last kept frame: {:.4} vs edge {end:.4}", app.t);
        assert!((app.videos[0].shown_pts - app.t).abs() < 1e-3);
        // The clip's start: the first kept frame, at the edge itself.
        drag(&mut app, 0.0, dur * 0.2);
        // Until the release, what the drag removed is open space: the clip's
        // start is under the pointer, not snapped to the lanes' start.
        assert!(app.cut_clip_at(lane.x + 2.0, y).is_none(), "the gap stays open while the edge is held");
        app.mouse_released();
        app.tick(0.016, vp, 1.0);
        assert!(app.cut.as_ref().unwrap().settling(), "released, the gap closes over a tween");
        assert!(app.cut_clip_at(lane.x + 2.0, y).is_none(), "not in one jump");
        settle(&mut app);
        assert!(!app.cut.as_ref().unwrap().settling());
        let start = app.cut.as_ref().unwrap().keeps()[0].0;
        assert!(start > 0.0 && (app.t - start).abs() < 1e-3);
        assert!((app.videos[0].shown_pts - start).abs() < 1e-3);
        // Neither trim left a gap: the clip starts the lanes, and nothing
        // lies past its end.
        let (seg, _) = app.cut_clip_at(lane.x + 2.0, y).expect("the trimmed clip sits at the lanes' start");
        assert!((seg.start - start).abs() < 1e-6 && (seg.end - end).abs() < 1e-6);
        let last = lane.x + ((end - start) * pps) as f32;
        assert!(app.cut_clip_at(last - 4.0, y).is_some());
        assert!(app.cut_clip_at(last + 4.0, y).is_none());
    }

    /// Process and Export take the timeline's OUTPUT: neither rests on
    /// removed material, playback there jumps it, and both transports are
    /// handed the kept ranges.
    #[test]
    fn process_and_export_take_the_timelines_output() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.show_ui = true;
        app.set_cut_mode(true);
        let settle = |app: &mut App| for _ in 0..40 {
            app.tick(0.016, vp, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        settle(&mut app);
        let (a, b) = {
            let c = app.cut.as_mut().unwrap();
            c.snap = Snap::Frame;
            c.set_in(c.duration * 0.25);
            c.set_out(c.duration * 0.5);
            assert!(c.cut_selection());
            c.cuts()[0]
        };
        let keeps = app.cut.as_ref().unwrap().keeps();
        for page in [WorkspacePage::Process, WorkspacePage::Export] {
            app.select_workspace_mode(WorkspacePage::Timeline);
            app.seek_all((a + b) / 2.0, true);
            settle(&mut app);
            assert!(app.t > a && app.t < b, "the Timeline may rest on a ghost");
            app.select_workspace_mode(page);
            settle(&mut app);
            assert!((app.t - b).abs() < 1.5 / app.fps, "{page:?} rested at {} inside the cut {a}..{b}", app.t);
            assert_eq!(app.processors.keeps, keeps);
            assert_eq!(app.export_page.keeps, keeps);
            // Playing into the cut comes out at its far side.
            app.seek_all((a - 3.0 / app.fps).max(0.0), true);
            settle(&mut app);
            app.playing = true;
            for _ in 0..30 {
                app.tick(0.016, vp, 1.0);
                std::thread::sleep(std::time::Duration::from_millis(5));
                assert!(app.t < a || app.t >= b - 1e-3, "{page:?} played removed material at {}", app.t);
            }
            app.playing = false;
        }
    }

    /// Resting on the timeline prefetches the frame a click there would
    /// seek to; playback lets the decoder go again.
    #[test]
    fn timeline_hover_prefetches_after_a_rest() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        let vp = (1280.0, 720.0);
        app.playing = false;
        app.show_ui = true;
        app.set_cut_mode(true);
        app.tick(0.016, vp, 1.0);
        let lane = app.cut_lanes().video;
        app.cursor_moved(lane.x + lane.w * 0.7, lane.y + lane.h / 2.0);
        let want = app.cut_hover_playhead().expect("the lane previews a seek");
        app.tick(0.016, vp, 1.0);
        assert!(app.cut_prefetch.is_none(), "no prefetch before the pointer rests");
        std::thread::sleep(PREFETCH_DWELL + std::time::Duration::from_millis(10));
        app.tick(0.016, vp, 1.0);
        assert_eq!(app.cut_prefetch, Some(want));
        app.playing = true;
        app.tick(0.016, vp, 1.0);
        assert!(app.cut_prefetch.is_none(), "playback ends the prefetch");
    }

    #[test]
    fn encode_indicator_tracks_edits_across_pages_and_focused_sources() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert_eq!(app.encode_status().0, "STREAM COPY");
        let mut cut = crate::cut::Cut::new(&clip, 4.0, std::sync::Arc::new(|| {}));
        cut.set_keys(vec![0.0, 1.0, 2.0, 3.0]);
        cut.snap = crate::cut::Snap::Frame;
        cut.set_in(0.5);
        cut.set_out(1.5);
        cut.cut_selection();
        app.cut = Some(cut);
        app.cut_video = app.active;
        assert_eq!(app.encode_status().0, "PARTIAL RE-ENCODE");
        assert!(app.source_copy_blocker(0).is_some());
        assert!(app.source_copy_blocker(1).is_none());
        app.crop = Some(Crop { x: 0.0, y: 0.0, w: 160.0, h: 90.0 });
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE");
        app.crop = None;
        app.cut.as_mut().unwrap().undo();
        assert_eq!(app.encode_status().0, "STREAM COPY");
        app.cut.as_mut().unwrap().set_in(0.5);
        app.cut.as_mut().unwrap().set_out(1.5);
        app.cut.as_mut().unwrap().cut_selection();
        app.active = 1;
        assert_eq!(app.encode_status().0, "STREAM COPY", "another source has no timeline edits");
        app.videos[1].input_crop = Some(Crop { x: 0., y: 0., w: 160., h: 90. });
        assert_eq!(app.encode_status().0, "STREAM COPY", "an upright MP4's saved crop is container metadata");
        assert!(app.source_copy_blocker(1).is_none());
        app.videos[1].info.rotation = Some(90.);
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE", "a rotated picture's saved crop survives leaving its editor and needs rendering");
        assert!(app.source_copy_blocker(1).is_some());
        app.videos[1].info.rotation = None;
        app.videos[1].input_crop = None;
        app.export_page.prores = true;
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE", "explicit codec conversion encodes pixels");
        assert!(app.source_copy_blocker(1).is_none(), "choosing an encoder does not change source eligibility");
        app.export_page.prores = false;
        app.export_page.open = true;
        assert_eq!(app.encode_status().0, "FULL RE-ENCODE");
        app.export_page.lossless = true;
        let frame = app.tick(0.0, (1280.0, 800.0), 1.0);
        assert_eq!(app.encode_status().0, "STREAM COPY");
        assert!(!frame.items.iter().any(|item| matches!(item, Item::Text(t) if t.text == "STREAM COPY")),
            "the footer carries no status lamp: the rail's clip card shows it");
        assert!(!frame.items.iter().any(|item| matches!(item, Item::Text(t) if t.text == "READY")));
        app.export_page.open = false;
        for width in [720.0, 900.0, 1280.0] {
            app.vp.0 = width;
            for cut_mode in [false, true] {
                app.cut_mode = cut_mode;
                let tabs = app.mode_selector().rect;
                assert!(tabs.x + tabs.w <= if app.has_inspector_toggle() { app.inspector_toggle().x } else { width });
            }
        }
    }

    /// A lone clip opens on the timeline; a second one drops back to Sources.
    #[test]
    fn a_lone_clip_opens_in_timeline_mode() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(!app.cut_mode, "tests start in Sources");
        app.set_cut_default(true);
        assert!(app.cut_mode, "one file should open on the timeline");
        app.add_videos(vec![mk_video(&clip)], false);
        assert!(!app.cut_mode, "two files compare in Sources");
        // Opening another file keeps the previous sources available.
        app.add_videos(vec![mk_video(&clip)], true);
        assert!(!app.cut_mode);
        assert_eq!(app.active, 2);
        // --mask style: the mask tool takes it back.
        app.key(Key::Char('m'));
        assert!(app.mask_mode && !app.cut_mode);
    }

    /// A sound clip is picked (and outlined) like a picture clip, in its own row.
    #[test]
    fn a_sound_clip_can_be_picked_too() {
        let Some(_) = test_clip() else { return };
        let dir = std::env::temp_dir().join("abner_app_test");
        let clip = dir.join("with_audio.mp4");
        if !clip.exists() {
            let ok = Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc2=duration=4:size=320x180:rate=30"])
                .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30", "-c:a", "aac"])
                .arg(&clip).status().map(|s| s.success()).unwrap_or(false);
            assert!(ok, "failed to generate the clip with audio");
        }
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && !c.reading_wave() && !c.wave.is_empty())));
        app.key(Key::Space);
        let l = app.cut_lanes();
        let (v, a) = (l.video, l.audio.expect("a sound lane"));
        app.mouse_down(v.x + v.w * 0.4, a.y + a.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, true)], "the sound clip is picked");
        app.mouse_down(v.x + v.w * 0.4, v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 4.0, false)], "and the picture clip replaces it");
        // A selected piece scrolled under the gutter keeps its outline clipped.
        app.cut.as_mut().unwrap().t0 = 1.0;
        for audio in [false, true] {
            app.cut_picks = vec![(0.0, 4.0, audio)];
            let mut items = Vec::new();
            app.build_cut_timeline(&mut items);
            let mut clip = None;
            let mut saw_outline = false;
            for item in &items {
                match item {
                    Item::Clip(r) => clip = *r,
                    Item::Rect(r) if r.border_w == 2.0 && r.border_color == hex_color(0xffffff) => {
                        let bounds = clip.expect("selection must remain clipped");
                        assert_eq!(bounds.x, v.x);
                        assert_eq!(bounds.w, v.w);
                        let lane = if audio { app.cut_lanes().audio.unwrap() } else { v };
                        assert_eq!(r.r.y, lane.y, "selection stays inside the clip");
                        assert_eq!(r.r.h, lane.h);
                        assert_eq!(r.radius, 7.0);
                        saw_outline = true;
                    }
                    _ => {}
                }
            }
            assert!(saw_outline);
            assert!(matches!(items.last(), Some(Item::Clip(None))));
        }
    }

    #[test]
    fn cut_thumbnail_posters_load_and_the_hovered_one_plays() {
        let Some(source) = test_clip() else { return };
        // A longer clip stays below individual-frame detail at fit-to-window.
        let clip = source.with_file_name("poster-hover.mp4");
        assert!(Command::new("ffmpeg").args(["-v","error","-y","-stream_loop","1","-i"]).arg(&source)
            .args(["-c","copy"]).arg(&clip).status().unwrap().success());
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let rects = app.cut_thumb_rects();
        assert_eq!(rects.len(), 1, "one kept clip, one thumbnail");
        let (key, _, r) = rects[0].clone();
        let v = app.cut_lanes().video;
        assert!(r.x >= v.x && (r.w / r.h - 16.0 / 9.0).abs() < 0.05);
        assert_eq!(r.y, v.y + 1.0);
        assert_eq!(r.h, v.h - 2.0, "poster fills the clip height inside its border");
        let old_pps = app.cut.as_ref().unwrap().pps;
        app.cut.as_mut().unwrap().pps = 8.0;
        let narrow = app.cut_thumb_rects();
        assert_eq!(narrow.len(), 1, "short clips retain a cropped poster");
        assert!(narrow[0].2.w < r.w);
        app.cut.as_mut().unwrap().pps = old_pps;
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.slot_of(key).is_some()), "the poster arrives");
        assert!(app.cut_thumb.play.is_none(), "nothing plays until the pointer is on it");

        app.cursor_moved(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.play.is_some()));
        assert_eq!(app.cut_thumb.hover, Some(key));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut_thumb.play.as_ref().is_some_and(|p| p.t > p.start + 0.2)), "its own clock advances");

        let hover_time = app.cut_thumb.play.as_ref().unwrap().t;
        app.mouse_down(app.cursor.0, app.cursor.1);
        app.tick(0.010, (1280.0, 800.0), 2.0);
        assert!(app.cut_thumb.play.as_ref().is_some_and(|p| p.t >= hover_time), "pressing preserves the hover decoder");
        app.mouse_up();
        app.cursor_moved(r.x + r.w / 2.0, app.cut_lanes().ruler.y + 4.0);
        app.tick(0.010, (1280.0, 800.0), 2.0);
        assert!(app.cut_thumb.play.is_none() && app.cut_thumb.hover.is_none(), "leaving stops it");
    }

    #[test]
    fn fit_cell_crops_and_pads_to_the_atlas_cell() {
        let (cw, ch) = (recent::THUMB_W, recent::THUMB_H);
        let tall = vec![200u8; (cw * (ch + 40) * 4) as usize];
        let cell = fit_cell(&tall, cw, ch + 40);
        assert_eq!(cell.len(), (cw * ch * 4) as usize);
        assert_eq!(cell[0], 200);
        let short = vec![200u8; (cw * (ch - 40) * 4) as usize];
        let cell = fit_cell(&short, cw, ch - 40);
        assert_eq!((cell[0], cell[3]), (0, 255), "padding is opaque black");
        assert_eq!(cell[(21 * cw * 4) as usize], 200, "the picture sits in the middle");
    }

    #[test]
    fn split_guide_previews_pixels_without_moving_clock_and_restores_on_leave() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        let pixels = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let desc = app.tick(0.0, (1280.0, 800.0), 2.0);
                if let Some(upload) = desc.uploads.into_iter().last() { break upload.buf; }
                assert!(Instant::now() < deadline, "frame was not delivered");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        app.seek_all(1.0, true);
        let expected = pixels(&mut app);
        app.seek_all(0.0, true);
        let original = pixels(&mut app);
        assert_ne!(expected, original);
        let lane = app.cut_lanes().video;
        let x = lane.x + ((1.0 - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.split_tool = true;
        app.cursor_moved(x, lane.y + lane.h / 2.0);
        assert_eq!(app.cut_razor(), Some(1.0));
        assert_eq!(pixels(&mut app), expected, "canvas receives the split frame");
        assert_eq!(app.t, 0.0, "preview leaves the playhead alone");
        assert!(!app.playing);
        // Change target twice before delivery: only the newest seek may appear.
        app.cut.as_mut().unwrap().snap = Snap::Frame;
        app.cursor_moved(x + 10.0, lane.y + 20.0);
        app.update_split_preview();
        app.cursor_moved(x, lane.y + 20.0);
        app.update_split_preview();
        assert_eq!(pixels(&mut app), expected);
        app.cursor_left();
        assert_eq!(pixels(&mut app), original, "leaving restores the playhead frame");
        assert!(app.split_preview.is_none());
        assert_eq!(app.t, 0.0);
        app.cursor_moved(x, lane.y + 20.0);
        assert_eq!(pixels(&mut app), expected);
        app.split_tool = false;
        assert_eq!(pixels(&mut app), original, "turning the tool off restores playback");
        assert!(app.split_preview.is_none());
    }

    #[test]
    fn movie_icon_toggles_clip_posters_without_seeking() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        const WIN: (f32, f32) = (1100.0, 800.0);
        app.set_cut_default(true);
        app.playing = false;
        app.tick(0.0, WIN, 2.0);
        // The zoom never goes below the whole clip, so the window sets it: at
        // 1280 px this 4 s, 30 fps clip fits at >10 px a frame, where frame
        // markers replace the posters. The keyframe scan refits the zoom when
        // it lands, so let it land first.
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.cut.as_ref().unwrap().scanning() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            app.tick(0.0, WIN, 2.0);
        }
        assert!(!app.cut.as_ref().unwrap().scanning(), "keyframe scan never finished");
        assert!(!app.frame_markers_visible(), "the fitted zoom should be below frame markers");
        assert!(!app.cut_thumb_rects().is_empty());
        let control = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::TogglePosters))).unwrap();
        let t = app.t;
        app.mouse_down(control.r.x + 12.0, control.r.y + 12.0);
        app.mouse_up();
        app.tick(0.0, WIN, 2.0);
        assert!(app.cut_thumb_rects().is_empty());
        assert!(app.cut_thumb.play.is_none());
        assert_eq!(app.t, t);
        assert!(app.cut_drag.is_none());
        app.mouse_down(control.r.x + 12.0, control.r.y + 12.0);
        app.mouse_up();
        assert!(!app.cut_thumb_rects().is_empty());
        assert_eq!(app.t, t);
    }

    #[test]
    fn hover_playhead_matches_click_and_hides_for_other_actions() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.set_cut_default(true);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| !a.cut.as_ref().unwrap().scanning()));
        app.playing = false;
        for detail in [false, true] {
            if detail { app.cut.as_mut().unwrap().pps = app.fps * 100.0; }
            let lane = app.cut_lanes().ruler;
            let x = lane.x + 143.0;
            let y = lane.y + 4.0;
            app.cursor_moved(x, y);
            let before = app.t;
            let target = app.cut_hover_playhead().expect("ruler previews a seek");
            assert_eq!(app.t, before, "hover does not seek");
            app.mouse_down(x, y);
            assert!((app.t - target).abs() < 1e-9);
            assert!(app.cut_hover_playhead().is_none(), "hidden while dragging");
            app.mouse_up();
        }
        let lane = app.cut_lanes().video;
        app.split_tool = true;
        app.cursor_moved(lane.x + 143.0, lane.y + 20.0);
        assert!(app.cut_hover_playhead().is_none(), "split tool does not seek");
        let ruler = app.cut_lanes().ruler;
        app.cursor_moved(ruler.x + 143.0, ruler.y + 4.0);
        assert!(app.cut_hover_playhead().is_none(), "split tool hides preview outside clips too");
        app.split_tool = false;
        assert!(app.cut_hover_playhead().is_some(), "turning split off restores the preview");
        app.cursor_moved(lane.x - 20.0, lane.y);
        assert!(app.cut_hover_playhead().is_none(), "gutter does not seek");
        app.cursor_inside = false;
        assert!(app.cut_hover_playhead().is_none());
    }

    #[test]
    fn split_tool_preview_and_click_use_nearest_key_or_next_frame() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::Char('t'));
        app.tick(0.01, (1280.0, 800.0), 2.0);
        app.playing = false;
        app.cut.as_mut().unwrap().set_keys(vec![0.0, 1.0, 2.0, 3.0]);
        let lane = app.cut_lanes().video;
        let at = |app: &App, t: f64| lane.x + ((t - app.cut.as_ref().unwrap().t0) * app.cut.as_ref().unwrap().pps) as f32;
        app.cursor_moved(at(&app, 1.7), lane.y + lane.h / 2.0);
        assert!(app.cut_razor().is_none(), "no preview with the tool off");
        app.cut_action(CutAction::ToggleSplit);
        assert_eq!(app.cut_razor(), Some(2.0), "nearest key, not the previous key");
        let time = app.t;
        app.mouse_down(app.cursor.0, app.cursor.1);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[2.0]);
        assert_eq!(app.t, time, "splitting does not scrub");
        assert!(app.split_tool, "tool remains armed for repeated cuts");
        app.cut_action(CutAction::Snap(Snap::Frame));
        app.cursor_moved(at(&app, 1.213), lane.y + lane.h / 2.0);
        let expected = (1.213 * app.fps).ceil() / app.fps;
        assert!((app.cut_razor().unwrap() - expected).abs() < 1e-6);
        app.mouse_down(app.cursor.0, app.cursor.1);
        assert!(app.cut.as_ref().unwrap().splits().iter().any(|t| (*t - expected).abs() < 1e-6));
        app.key(Key::Escape);
        assert!(!app.split_tool && app.cut_mode);
        assert!(app.cut_razor().is_none());
    }

    #[test]
    fn encode_buttons_render_gops_and_replace_the_working_source() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.key(Key::Char('t')); app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| {
            let c = a.cut.as_ref().unwrap();
            !c.scanning() && !c.frames.is_empty() && c.frame_info.len() == c.frames.len()
        }));
        let at = app.cut.as_ref().unwrap().frames[10];
        let cut = app.cut.as_mut().unwrap(); cut.snap = Snap::Frame; cut.split(at);
        assert_eq!(cut.pending_gops()[0].encode_start, at);
        let regions = app.cut_encode_regions();
        assert_eq!(regions.len(), 1, "I/P prefix has no purple encoding region");
        let (_, region) = regions.into_iter().find(|(_, r)| r.w >= 54.0).unwrap();
        let lane = app.cut_lanes().video;
        let c = app.cut.as_ref().unwrap();
        assert!(region.x >= lane.x + ((at-c.t0)*c.pps) as f32);
        let button = App::encode_button(region);
        app.mouse_down(button.x+button.w/2.0, button.y+button.h/2.0); app.mouse_up();
        assert!(app.cut.as_ref().unwrap().encoding());
        assert!(tick_until(&mut app, Duration::from_secs(15), |a| {
            let c = a.cut.as_ref().unwrap(); !c.encoding() && !c.scanning()
        }));
        let cut = app.cut.as_ref().unwrap();
        assert!(cut.pending_gops().is_empty(), "{}", cut.status);
        assert_ne!(app.videos[0].info.path, clip);
        assert!(cut.keys.iter().any(|k| (*k-at).abs() < 1e-4));
        let working = app.videos[0].info.path.clone();
        let controls = app.controls();
        let all = controls.iter().find(|c| matches!(c.action, Action::Cut(CutAction::EncodeAll))).unwrap();
        assert_eq!(all.label, "Repair GOPs");
        assert!(all.hint.is_empty());
        assert!(all.r.y >= app.vp.1 - CUT_STATUS_H, "Render lives in the footer");
        // Empty batch is a no-op, not another generation of the source.
        app.cut_action(CutAction::EncodeAll);
        assert!(!app.cut.as_ref().unwrap().encoding());
        drop(app); std::fs::remove_file(working).unwrap();
    }

    #[test]
    fn completed_encode_belongs_to_its_source_after_switching_modes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.key(Key::Char('t'));
        app.set_cut_mode(false); app.select(1);
        let owned = app.cut_video;
        app.cut.as_mut().unwrap().reload = Some(clip.clone());
        app.videos[owned].linked_copy = true;
        app.videos[1].linked_copy = true;
        app.tick(0.01, (1280.0, 800.0), 2.0);
        assert!(!app.videos[owned].linked_copy);
        assert!(app.videos[1].linked_copy, "completion must not replace the newly focused source");
        app.set_cut_mode(true);
        assert_eq!(app.cut_video, 1, "even identical linked paths have independent edits");
    }

    /// ⌘-click adds a clip to the picks (and takes one out again) without
    /// moving the playhead; a drag from a vacant row sweeps a rubber band
    /// over every clip it touches; the Delete button cuts the whole set as one undo
    /// step; a plain click on a vacant row lets go and seeks.
    #[test]
    fn cmd_click_and_rubber_band_pick_several_clips() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && c.pps > 0.0)));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| !a.cut.as_ref().unwrap().reading_wave()));
        // Give the band a deterministic audio lane, independent of worker timing.
        app.cut.as_mut().unwrap().wave = vec![128; 100];
        app.playing = false;
        for t in [1.0, 2.0, 3.0] { assert!(app.cut.as_mut().unwrap().split(t)); }
        assert_eq!(app.cut.as_ref().unwrap().segments().len(), 4);
        let lanes = app.cut_lanes();
        let v = lanes.video;
        let x_of = |app: &App, t: f64| { let c = app.cut.as_ref().unwrap(); v.x + ((t - c.t0) * c.pps) as f32 };

        app.mouse_down(x_of(&app, 0.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)]);
        let held = app.t;
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, true, false);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (2.0, 3.0, false)], "⌘-click adds");
        assert_eq!(app.t, held, "⌘-click leaves the playhead");
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, true, false);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)], "⌘-click again takes it out");

        // ⇧-click picks the run from the newest pick through the clicked clip.
        app.mouse_down_with_mods(x_of(&app, 3.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (1.0, 2.0, false), (2.0, 3.0, false), (3.0, 4.0, false)], "⇧-click picks what lies between");
        assert_eq!(app.t, held, "⇧-click leaves the playhead");
        assert!(app.join_picks().is_some(), "and the run is joinable");
        app.cut_picks = vec![(2.0, 3.0, false)];
        app.mouse_down_with_mods(x_of(&app, 0.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 3.0, false), (0.0, 1.0, false), (1.0, 2.0, false)], "⇧-click runs leftward too");
        app.cut_picks.clear();
        app.mouse_down_with_mods(x_of(&app, 2.5), v.y + v.h / 2.0, false, false, true);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(2.0, 3.0, false)], "with nothing picked ⇧-click is a click");
        app.mouse_down(x_of(&app, 0.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false)]);

        // The band: from the caption row up across the picture row.
        let band_rows = app.cut_band_rows().unwrap();
        assert!(contains(band_rows, x_of(&app, 0.5), lanes.subs.y + 2.0));
        app.mouse_down(x_of(&app, 1.5), lanes.subs.y + 2.0);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { add: false, .. })));
        assert!(app.cut_picks.is_empty(), "a plain band starts from nothing");
        app.cursor_moved(x_of(&app, 3.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(1.0, 2.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (1.0, 2.0, true), (2.0, 3.0, true), (3.0, 4.0, true)]);
        let mut items = Vec::new();
        app.build_cut_timeline(&mut items);
        assert!(items.iter().any(|i| matches!(i, Item::Rect(r) if r.border_w == 1.0 && r.border_color == ACCENT)), "the band is drawn");
        app.cursor_moved(x_of(&app, 2.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(1.0, 2.0, false), (2.0, 3.0, false), (1.0, 2.0, true), (2.0, 3.0, true)], "shrinking the band drops clips again");
        app.mouse_up();
        assert_eq!(app.cut_picks.len(), 4, "the picks outlive the band");
        assert_eq!(app.t, held, "a band does not move the playhead");

        // The band also starts from the chapter row above the picture.
        let chapters = lanes.chapters.expect("the test window is tall enough for a chapter row");
        app.cut_picks.clear();
        app.mouse_down(x_of(&app, 0.75), chapters.y + chapters.h / 2.0);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { .. })), "a drag from the chapter row is a band");
        app.cursor_moved(x_of(&app, 2.5), v.y + v.h / 2.0);
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (1.0, 2.0, false), (2.0, 3.0, false)]);
        app.mouse_up();
        assert_eq!(app.t, held, "a band from the top does not move the playhead either");
        app.mouse_down(x_of(&app, 0.5), lanes.ruler.y + 4.0);
        assert!(!matches!(app.cut_drag, Some(CutDrag::Band { .. })), "the ruler is still a scrub");
        app.mouse_up();
        app.seek_all(held, true);

        // ⌘-band keeps what was picked.
        app.cut_picks = vec![(0.0, 1.0, false)];
        app.mouse_down_with_mods(x_of(&app, 2.5), lanes.subs.y + 2.0, false, true, false);
        app.cursor_moved(x_of(&app, 3.5), v.y + v.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut_picks, vec![(0.0, 1.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (2.0, 3.0, true), (3.0, 4.0, true)]);

        // J joins adjacent picks into one clip; with an unpicked clip between
        // them it is dead — on the key and on the footer button alike.
        let join = app.controls().into_iter().find(|c| matches!(c.action, Action::Cut(CutAction::Join))).expect("Join is a control");
        assert_eq!((join.label.as_str(), join.hint), ("Join", "J"));
        assert!(app.join_picks().is_none(), "0–1 and 2–3 have 1–2 between them");
        app.key(Key::Char('j'));
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0, 3.0], "a dead Join changes nothing");
        assert!(app.cut.as_ref().unwrap().status.contains("adjacent"));
        assert_eq!(app.cut_picks.len(), 5, "and keeps the picks");
        app.cut_picks = vec![(2.0, 3.0, false), (3.0, 4.0, false), (3.0, 4.0, true)];
        assert_eq!(app.join_picks(), Some(vec![(2.0, 3.0), (3.0, 4.0)]), "sound and picture rows are one clip");
        app.mouse_down(join.r.x + join.r.w / 2.0, join.r.y + join.r.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0]);
        assert_eq!(app.cut_picks, vec![(2.0, 4.0, false)], "the joined clip stays picked");
        app.key(Key::Char('j'));
        assert!(app.cut.as_ref().unwrap().status.contains("two or more"));
        app.key(Key::Undo);
        assert_eq!(app.cut.as_ref().unwrap().splits(), &[1.0, 2.0, 3.0]);
        app.cut_picks = vec![(0.0, 1.0, false), (2.0, 3.0, false), (3.0, 4.0, false), (2.0, 3.0, true), (3.0, 4.0, true)];

        // Delete selected clips in reverse click order, with the playhead elsewhere.
        let picks = app.cut_picks.clone();
        app.cut_picks = vec![(2.0, 3.0, true), (0.0, 1.0, false), (2.0, 3.0, false)];
        app.t = 1.5;
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 1.0), (2.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());

        // With no picks, delete the current clip and land on the next kept clip.
        app.t = 2.5;
        assert!(app.cut_picks.is_empty());
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(2.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.t = 1.0;
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(1.0, 3.0)]);
        assert_eq!(app.t, 3.0);
        app.key(Key::Backspace);
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(1.0, 4.0)]);
        assert_eq!(app.t, 3.0, "no later clip");
        for _ in 0..3 { app.key(Key::Undo); }

        // The Delete button cuts the picked set as one undo step.
        app.cut_picks = picks;
        let delete = app.cut_footer_delete();
        app.mouse_down(delete.x + delete.w / 2.0, delete.y + delete.h / 2.0);
        app.mouse_up();
        assert_eq!(app.cut.as_ref().unwrap().cuts(), &[(0.0, 1.0), (2.0, 4.0)]);
        assert!(app.cut_picks.is_empty());
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "the set undoes as one step");

        // Click a vacant row away from the playhead grip.
        app.t = 0.5;
        app.cut_picks = vec![(0.0, 1.0, false)];
        app.mouse_down(x_of(&app, 2.5), lanes.subs.y + 2.0);
        app.mouse_up();
        assert!(app.cut_picks.is_empty());
        assert!((app.t - 2.5).abs() < 0.1, "clicked at 2.5, playhead at {}", app.t);
        assert!(app.cut_drag.is_none());
    }

    #[test]
    fn pointer_seek_stays_exact_as_decoded_frames_arrive() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        app.playing = false;
        let lane = app.cut_lanes().video;
        for fraction in [0.7137, 0.2237, 0.6137] {
            app.mouse_down(lane.x + lane.w * fraction, lane.y + lane.h / 2.0);
            let target = app.t;
            let start = Instant::now();
            while app.videos[0].pending && start.elapsed() < Duration::from_secs(5) {
                app.tick(0.01, (1280.0, 800.0), 2.0);
                assert_eq!(app.t, target, "decoder must not move a pointer-owned playhead");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!app.videos[0].pending, "seek completed");
            assert!((app.videos[0].shown_pts - target).abs() < 1.0 / 30.0, "the exact frame: {} vs {target}", app.videos[0].shown_pts);
            app.mouse_up();
            for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); assert_eq!(app.t, target); }
        }
    }

    #[test]
    fn dragging_near_playhead_scrubs_instead_of_selecting() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning() && c.pps > 0.0)));
        let lanes = app.cut_lanes();
        let y = lanes.subs.y + 2.0;
        for offset in [-PLAYHEAD_GRAB, 0.0, PLAYHEAD_GRAB] {
            app.t = 2.0;
            app.playing = true;
            let cut = app.cut.as_ref().unwrap();
            let x = lanes.video.x + ((app.t - cut.t0) * cut.pps) as f32;
            app.mouse_down(x + offset, y);
            assert!(matches!(app.cut_drag, Some(CutDrag::Scrub)));
            assert!(!app.playing);
            let before = app.t;
            app.cursor_moved(x + 30.0, y);
            assert!(app.t > before);
            assert!(app.cut_band_rect().is_none());
            app.mouse_up();
            assert!(app.playing);
        }
        app.t = 2.0;
        let cut = app.cut.as_ref().unwrap();
        let x = lanes.video.x + ((app.t - cut.t0) * cut.pps) as f32;
        app.mouse_down(x + PLAYHEAD_GRAB + 2.0, y);
        assert!(matches!(app.cut_drag, Some(CutDrag::Band { .. })));
        app.mouse_up();
    }

    #[test]
    fn holding_the_timeline_pauses_playback_until_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.playing = true;
        let l = app.cut_lanes();
        app.mouse_down(l.video.x + l.video.w * 0.5, l.ruler.y + 4.0);
        assert!(!app.playing, "the press holds the playhead");
        let held = app.t;
        app.cursor_moved(l.video.x + l.video.w * 0.25, l.ruler.y + 4.0);
        assert!(app.t < held && !app.playing, "the playhead follows the pointer");
        let there = app.t;
        for _ in 0..10 { app.tick(0.05, (1280.0, 800.0), 2.0); }
        assert!((app.t - there).abs() < 1e-6, "the clock stays put while the button is down");
        app.mouse_up();
        assert!(app.playing, "release lets playback continue");

        app.playing = false;
        app.mouse_down(l.video.x + 40.0, l.ruler.y + 4.0);
        app.mouse_up();
        assert!(!app.playing, "a paused clip stays paused");
    }

    #[test]
    fn cut_mode_u_undoes_and_the_wheel_zooms_the_track() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        app.key(Key::Char('x'));
        assert_eq!(app.cut.as_ref().unwrap().cuts().len(), 1);
        app.key(Key::Char('u'));
        assert!(app.cut.as_ref().unwrap().cuts().is_empty(), "U should undo the cut");

        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.5, v.y + 10.0);
        let before = app.cut.as_ref().unwrap().pps;
        app.scroll(0.0, 20.0);
        let zoomed = app.cut.as_ref().unwrap().pps;
        assert!(zoomed > before, "swiping down should zoom in: {before} -> {zoomed}");
        app.scroll(0.0, -20.0);
        assert!(app.cut.as_ref().unwrap().pps < zoomed, "swiping up should zoom back out");
        // Anywhere on the panel counts: the ruler, the gutter, the toolbar.
        let l = app.cut_lanes();
        for (x, y) in [(l.ruler.x + 40.0, l.ruler.y + 4.0), (l.video.x - 30.0, l.video.y + 10.0), (app.workspace().transport.x + 300.0, app.workspace().transport.y + 25.0)] {
            app.cursor_moved(x, y);
            let before = app.cut.as_ref().unwrap().pps;
            app.scroll(0.0, 20.0);
            assert!(app.cut.as_ref().unwrap().pps > before, "no zoom at ({x}, {y})");
        }
        // Pinch: spreading zooms in, closing zooms out.
        let before = app.cut.as_ref().unwrap().pps;
        let anchor_before = app.cut_time_at(app.cursor.0);
        app.pinch(0.2);
        assert!(app.cut.as_ref().unwrap().pps > before, "spreading should zoom in");
        assert!((app.cut_time_at(app.cursor.0) - anchor_before).abs() < 1e-6, "pinch preserves the time under the pointer");
        app.pinch(-0.2);
        assert!((app.cut.as_ref().unwrap().pps - before).abs() < 1e-6, "pinching inward should zoom back out");
    }

    /// ⌥← / ⌥→ land on the neighbouring keyframe, exactly, off the timeline
    /// too: the first press reads the clip's keyframes and is made when they
    /// arrive. Export is the one page that ignores it.
    #[test]
    fn alt_arrows_step_keyframes_on_every_page_but_export() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        assert!(!app.playing && !app.cut_mode);
        let landed = |a: &App| !a.videos.iter().any(|v| v.seeking || v.pending);
        app.seek_all(0.4, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        // From between keyframes, back is the one before the clock.
        app.seek_all(2.5, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::KeyframeBack);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        app.key(Key::KeyframeBack);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        // Both streams are on that frame.
        for v in &app.videos { assert!((v.shown_pts - 1.0).abs() < 1e-3, "shown {}", v.shown_pts); }

        // Process: the panel's transport makes the same move.
        app.activate(Action::Tool(WorkspacePage::Process));
        assert!(app.processors.open);
        app.key(Key::KeyframeForward);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0), "t = {}", app.t);

        // Export: nothing moves.
        app.activate(Action::Tool(WorkspacePage::Export));
        assert!(app.export_page.open);
        app.key(Key::KeyframeForward);
        app.key(Key::KeyframeBack);
        for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert_eq!(app.t, 2.0);

        // The timeline steps through its own model.
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(app.cut_mode);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::KeyframeForward);
        assert_eq!(app.t, 3.0);
    }

    /// A container's keyframe times can sit off the player's frame grid (this
    /// is a Matroska file whose real rate drifts from its header's). The step
    /// shows the frame that holds the key and keeps the clock on the key's own
    /// time, so the next ⌥← leaves it instead of finding the same key again.
    #[test]
    fn keyframe_steps_follow_keys_that_sit_off_the_frame_grid() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        // Keys up to a third of a frame before their frames, as that file has them.
        app.cut.as_mut().unwrap().keys = vec![0.0, 0.988, 1.9986, 2.991];
        let shows = |a: &App, t: f64, frame: f64| landed(a) && a.t == t && (a.videos[0].shown_pts - frame).abs() < 1e-3;
        for (key, want, frame) in [(Key::KeyframeForward, 0.988, 1.0), (Key::KeyframeForward, 1.9986, 2.0),
            (Key::KeyframeForward, 2.991, 3.0), (Key::KeyframeBack, 1.9986, 2.0), (Key::KeyframeBack, 0.988, 1.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want, frame)),
                "want {want} on frame {frame}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // A frame step leaves from the frame on screen, not from the key's time.
        app.key(Key::Right);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 31.0 / 30.0).abs() < 1e-3),
            "shown {}", app.videos[0].shown_pts);
        app.key(Key::Left);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 1.0).abs() < 1e-3),
            "shown {}", app.videos[0].shown_pts);
    }

    /// On the timeline the picture follows ⌥← / ⌥→, not only the playhead.
    #[test]
    fn timeline_keyframe_steps_show_the_keyframe() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(app.cut_mode && !app.playing);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        let shows = |a: &App, t: f64| landed(a) && a.t == t && (a.videos[0].shown_pts - t).abs() < 1e-3;
        for (key, want) in [(Key::KeyframeForward, 1.0), (Key::KeyframeForward, 2.0), (Key::KeyframeForward, 3.0),
            (Key::KeyframeBack, 2.0), (Key::KeyframeBack, 1.0), (Key::KeyframeBack, 0.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want)),
                "want {want}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // With the pointer resting on the lanes (the hover prefetch running).
        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.6, v.y - 10.0);
        for _ in 0..40 { app.tick(0.01, (1280.0, 800.0), 2.0); std::thread::sleep(Duration::from_millis(10)); }
        for (key, want) in [(Key::KeyframeForward, 1.0), (Key::KeyframeForward, 2.0), (Key::KeyframeBack, 1.0)] {
            app.key(key);
            assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, want)),
                "hover, want {want}: t = {}, shown {}", app.t, app.videos[0].shown_pts);
        }
        // Held down: presses arrive faster than seeks land.
        for _ in 0..2 { app.key(Key::KeyframeForward); app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| shows(a, 3.0)),
            "burst: t = {}, shown {}", app.t, app.videos[0].shown_pts);
    }

    /// A held ⌥→ shows the keyframes it passes: a seek that lands while a
    /// newer press waits is drawn, not dropped, so footage whose landings are
    /// slower than the key repeat doesn't sit on one picture until release.
    #[test]
    fn superseded_key_steps_still_show_their_landings() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Space);
        app.activate(Action::Tool(WorkspacePage::Timeline));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        let landed = |a: &App| a.queued_seek.is_none() && !a.videos.iter().any(|v| v.seeking || v.pending);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        // Two presses with no frame drawn between: the second waits on the first.
        app.key(Key::KeyframeForward);
        app.key(Key::KeyframeForward);
        assert_eq!(app.queued_seek, Some((2.0, true)));
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos[0].shown_pts > 0.0));
        assert!((app.videos[0].shown_pts - 1.0).abs() < 1e-3, "the first landing is shown, got {}", app.videos[0].shown_pts);
        assert_eq!(app.t, 2.0, "the clock stays on the newest target");
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| landed(a) && (a.videos[0].shown_pts - 2.0).abs() < 1e-3));
        assert_eq!(app.t, 2.0);
        // A pointer seek still drops what it supersedes.
        app.seek_all(3.0, true);
        assert!(!app.step_seek);
    }

    /// The timeline's clip keys: B / E trim the clip under the playhead to
    /// start / end there, the clip chords move to its ends and to the next
    /// clip, and ⌘A picks every clip.
    #[test]
    fn timeline_clip_keys_trim_move_and_select() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        assert!(!app.timeline_keys());
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        assert!(app.timeline_keys());
        app.key(Key::Space);
        assert!(!app.playing);
        let landed = |a: &App| !a.videos.iter().any(|v| v.seeking || v.pending);
        // Keyframes every second over 4 s. B a little before 1 s: the clip
        // starts on that keyframe, and the playhead moves onto it.
        app.seek_all(0.9, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('b'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(0.0, 1.0)]);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        // E a little past 3 s: the clip ends there.
        app.seek_all(3.1, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('e'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(0.0, 1.0), (3.0, 4.0)]);
        assert!(!app.cut.as_ref().unwrap().exporting(), "E no longer exports");
        // A split at 2 s makes two clips, 1–2 and 2–3.
        app.seek_all(2.0, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::Char('s'));
        app.seek_all(1.5, true);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        app.key(Key::ClipEnd);
        assert!(tick_until(&mut app, Duration::from_secs(5), landed));
        assert!(app.t < 2.0 && app.t > 2.0 - 1.5 / 30.0, "the clip's last frame: {}", app.t);
        app.key(Key::ClipStart);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 1.0 && landed(a)), "t = {}", app.t);
        app.key(Key::NextClip);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t == 2.0 && landed(a)), "t = {}", app.t);
        app.key(Key::NextClip);
        for _ in 0..5 { app.tick(0.01, (1280.0, 800.0), 2.0); }
        assert_eq!(app.t, 2.0, "no clip after the last: nothing moves");
        app.key(Key::SelectAll);
        let picture: Vec<_> = app.cut_picks.iter().filter(|p| !p.2).map(|p| (p.0, p.1)).collect();
        assert_eq!(picture, [(1.0, 2.0), (2.0, 3.0)]);
        // One undo per edit: the split, E, B.
        app.key(Key::Undo); app.key(Key::Undo); app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());
    }

    /// The hover lift on a clip eases up over a few frames and back down after
    /// the pointer leaves; the loop stays hot only while it moves.
    #[test]
    fn cut_clip_hover_lift_tweens_in_and_out() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        app.key(Key::Space);
        let v = app.cut_lanes().video;
        app.cursor_moved(v.x + v.w * 0.5, v.y + v.h * 0.5);
        let (g, snd) = app.cut_clip_at(app.cursor.0, app.cursor.1).expect("a clip under the pointer");
        assert!(!snd);
        let d1 = app.tick(0.03, (1280.0, 800.0), 2.0);
        let l1 = app.cut_hot_level(g.start, false);
        assert!(l1 > 0.0 && l1 < 1.0, "rising: {l1}");
        assert!(d1.animating, "the loop stays hot while the lift rises");
        for _ in 0..10 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 1.0);
        assert!(!app.cut_hot_animating(), "settled: no redraws needed");
        app.mouse_down(app.cursor.0, app.cursor.1);
        for _ in 0..10 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 1.0, "pressing must not fade the hovered clip");
        app.mouse_up();
        app.tick(0.03, (1280.0, 800.0), 2.0);
        assert_eq!(app.cut_hot_level(g.start, false), 1.0);
        app.cursor_moved(v.x + v.w * 0.5, v.y - 200.0);
        app.tick(0.03, (1280.0, 800.0), 2.0);
        let l2 = app.cut_hot_level(g.start, false);
        assert!(l2 > 0.0 && l2 < 1.0, "falling: {l2}");
        for _ in 0..20 { app.tick(0.03, (1280.0, 800.0), 2.0); }
        assert_eq!(app.cut_hot_level(g.start, false), 0.0);
        assert!(app.timeline.hot.is_empty(), "settled zeros are dropped");
    }

    #[test]
    fn cut_mode_snaps_cuts_skips_and_undoes() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.started));
        app.key(Key::Char('t'));
        assert!(app.cut_mode);
        // The 4 s clip has a keyframe every second (-g 30 at 30 fps).
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.cut.as_ref().is_some_and(|c| !c.scanning())));
        assert_eq!(app.cut.as_ref().unwrap().keys.len(), 4);
        let l = app.workspace();
        // The canvas, its bar underneath, then the transport.
        let under = l.surface.button_bar.unwrap().r;
        assert_eq!(l.canvas.y + l.canvas.h, under.y);
        assert_eq!(under.y + under.h, l.transport.y);
        assert_eq!(l.transport.y + l.transport.h, l.timeline.y);
        assert_eq!(l.canvas.x + l.canvas.w, l.side.x);
        let lanes = app.cut_lanes();
        assert!(lanes.keys.y + lanes.keys.h <= l.timeline.y + l.timeline.h);

        app.key(Key::Space);
        assert!(!app.playing);
        app.seek_all(1.4, true);
        app.cut_action(CutAction::In);
        app.seek_all(1.7, true);
        app.cut_action(CutAction::Out);
        assert_eq!(app.cut.as_ref().unwrap().selection(), Some((1.0, 2.0)));
        app.key(Key::Char('x'));
        assert_eq!(app.cut.as_ref().unwrap().cuts(), [(1.0, 2.0)]);
        assert_eq!(app.cut.as_ref().unwrap().segments().len(), 3);

        // ⇧→ lands on the next keyframe, exactly.
        app.seek_all(2.2, true);
        app.key(Key::NextKeyframe);
        assert_eq!(app.t, 3.0);

        // Playing into the cut resumes at its end.
        app.seek_all(0.9, true);
        app.playing = true;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.t >= 2.0));
        assert!(app.t < 2.5, "jumped the cut rather than playing through it: {}", app.t);

        // A press on the lanes scrubs; the header's Undo button undoes.
        let v = app.cut_lanes().video;
        // The lanes are closed up over the cut, so half way along the 4 s
        // scale is 2 s of kept material: 3 s of the source.
        app.mouse_down(v.x + v.w * 0.5, v.y + 10.0);
        app.mouse_up();
        assert!((app.t - 3.0).abs() < 0.1, "{}", app.t);
        app.key(Key::Undo);
        assert!(app.cut.as_ref().unwrap().cuts().is_empty());

        // Leaving and coming back keeps the model; closing the clip drops it.
        app.key(Key::Char('x'));
        // The click on the lanes picked a clip: the first Esc lets go of it.
        app.key(Key::Escape);
        assert!(app.cut_mode && app.cut_picks.is_empty());
        app.key(Key::Escape);
        assert!(!app.cut_mode && app.cut.is_some());
        app.key(Key::Close);
        assert!(app.cut.is_none());
    }

    #[test]
    fn cmd_w_closes_the_focused_clip() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.5));
        app.key(Key::Char('3'));
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.active, 1, "focus clamps to the new last slot");
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        let t0 = app.t;
        assert!(t0 > 0.4, "closing a clip must not rewind the survivors");
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > t0 + 0.3));
        let (p0, p1) = (app.videos[0].shown_pts, app.videos[1].shown_pts);
        assert!((p0 - p1).abs() < 1.5 / app.fps, "survivors drifted: {p0} vs {p1}");

        app.key(Key::Close);
        app.key(Key::Close);
        assert!(!app.ready(), "closing the last clip is the launch window");
        app.take_cmds();
        app.key(Key::Close);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::CloseWindow)), "⌘W on empty closes the window");
    }

    #[test]
    fn option_drag_inserts_at_drop_boundary_including_blank_space() {
        let Some(clip) = test_clip() else { return };
        for destination in [0, 1, 3] {
            let mut app = mk_app(&clip, 3);
            app.playing = false;
            app.tick(0.0, (1280.0, 1400.0), 2.0);
            let from = app.source_rail().card(1).row;
            let x = from.x + from.w / 2.0;
            let y = if destination == 3 {
                app.source_rail().card(2).row.y + app.source_rail().rows[2].pitch + 10.0
            } else { app.source_rail().card(destination).row.y + 10.0 };
            assert!(contains(app.workspace().list, x, y));
            app.mouse_down_with_alt(x, from.y + 40.0, true);
            app.cursor_moved(x, y);
            app.mouse_released();
            assert_eq!(app.videos.len(), 4);
            assert_eq!(app.active, destination);
            assert!(app.videos[destination].linked_copy);
            assert_eq!(app.videos.iter().filter(|v| v.linked_copy).count(), 1);
        }
    }

    #[test]
    fn option_drag_duplicates_only_the_dragged_source_on_release() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        app.set_sources_width(280.0);
        app.playing = false;
        app.tick(0.0, (1280.0, 800.0), 2.0);
        let row = app.source_rail().card(0).row;
        let (x, y) = (row.x + row.w / 2.0, row.y + 40.0);
        app.mouse_down_with_alt(x, y, true);
        app.mouse_released();
        assert_eq!(app.videos.len(), 2, "Option-click is not a drag");
        let t = app.t;
        app.mouse_down_with_alt(x, y, true);
        app.cursor_moved(x + 10.0, y + 15.0);
        assert_eq!(app.videos.len(), 2, "no duplicate until release");
        app.mouse_released();
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 0);
        assert!(app.videos[app.active].linked_copy);
        assert_eq!(app.t, t);
        assert!(!app.playing);
        app.mouse_released();
        assert_eq!(app.videos.len(), 3, "one copy per gesture");
        app.mouse_down_with_alt(x, y, true);
        app.cursor_moved(x + 10.0, y + 15.0);
        app.cursor_left();
        app.mouse_released();
        assert_eq!(app.videos.len(), 3, "leaving cancels the gesture");
    }

    #[test]
    fn close_shuts_the_focused_source_and_leaves_empty_window_open() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.key(Key::Char('2'));
        app.key(Key::Backspace);
        assert_eq!(app.videos.len(), 3, "a bare ⌫ never closes a clip");
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.active, 1);
        assert!(app.take_cmds().iter().any(|c| matches!(c, Cmd::VideosChanged)));
        app.key(Key::Close);
        app.key(Key::Close);
        assert!(!app.ready());
        app.take_cmds();
        app.key(Key::Backspace);
        assert!(!app.take_cmds().iter().any(|c| matches!(c, Cmd::Quit)));
    }

    /// The 2a transport is a real control surface, not a picture of one:
    /// its buttons act and its seek bar scrubs, from the same rects the
    /// draw uses.
    #[test]
    fn transport_buttons_and_seek_bar_are_live() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        let vp = app.vp;

        // Play/pause disc toggles.
        let play = app.btn_play();
        assert!(app.playing);
        app.mouse_down(play.x + play.w / 2.0, play.y + play.h / 2.0);
        app.mouse_up();
        assert!(!app.playing, "clicking the disc should pause");

        // Next steps one frame forward and stays paused.
        let before = app.t;
        let next = app.btn_next();
        app.mouse_down(next.x + next.w / 2.0, next.y + next.h / 2.0);
        app.mouse_up();
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "step frame never arrived"
        );
        assert!(app.t > before, "next should advance: {before:.4} -> {:.4}", app.t);

        // A press on the seek track scrubs to that fraction, and never
        // starts a pan drag.
        let s = app.seek_rect(vp);
        app.mouse_down(s.x + s.w * 0.75, s.y + s.h / 2.0);
        assert!(app.scrubbing);
        assert!(app.drag.is_none(), "a seek press must not also pan");
        let want = 0.75 * (app.wrap - 0.05);
        assert!(
            (app.t - want).abs() < 0.2,
            "seek should land at ~75%: wanted {want:.3}, got {:.3}",
            app.t
        );
        app.mouse_up();
        assert!(!app.scrubbing);

        // A press on open frame still pans.
        app.mouse_down(vp.0 / 2.0, vp.1 / 2.0);
        assert!(app.drag.is_some());
    }

    /// Photo-style pinch: the content point under the pointer must stay
    /// under it across zooms, every video shares the transform, and Z
    /// resets.
    #[test]
    fn pinch_zooms_around_the_pointer_and_z_resets() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let _ = app.tick(0.0, (1280.0, 800.0), 2.0);
        app.cursor_moved(900.0, 300.0);
        let r0 = app.content_rect(0);
        let u0 = ((900.0 - r0.x) / r0.w, (300.0 - r0.y) / r0.h);
        app.pinch(0.5);
        app.pinch(0.5);
        assert!(app.zoom > 1.5, "zoom {}", app.zoom);
        let r1 = app.content_rect(0);
        let u1 = ((900.0 - r1.x) / r1.w, (300.0 - r1.y) / r1.h);
        assert!(
            (u0.0 - u1.0).abs() < 0.01 && (u0.1 - u1.1).abs() < 0.01,
            "content moved under the pointer: {u0:?} -> {u1:?}"
        );
        // Same-dims videos land on identical rects — position stays synced.
        let (ra, rb) = (app.content_rect(0), app.content_rect(1));
        assert!((ra.x - rb.x).abs() < 1e-3 && (ra.y - rb.y).abs() < 1e-3);
        app.key(Key::Char('z'));
        assert!((app.zoom - 1.0).abs() < 1e-6);
        assert_eq!(app.center, (0.5, 0.5));
    }

    /// ⌘0 shows the focused video one video pixel per physical pixel, in
    /// the plain view, the timeline and the Process page alike.
    #[test]
    fn cmd_zero_shows_original_size_in_every_video_view() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        let native = app.videos[0].info.width as f32;
        let scale = 2.0;
        let check = |app: &mut App, what: &str| {
            let _ = app.tick(0.0, (1280.0, 800.0), scale);
            app.key(Key::ActualSize);
            let _ = app.tick(0.0, (1280.0, 800.0), scale);
            let w = app.content_rect(app.active).w * scale;
            assert!((w - native).abs() < 0.5, "{what}: {w} physical px for a {native}px video");
            app.key(Key::Char('z'));
        };
        check(&mut app, "sources");
        app.key(Key::Char('t'));
        assert!(app.cut_mode);
        check(&mut app, "timeline");
    }

    /// `[`/`]` scale how fast the master clock runs; Backspace resets.
    #[test]
    fn speed_scales_the_master_clock() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        app.key(Key::Char(']'));
        app.key(Key::Char(']'));
        assert!((app.speed - 1.5625).abs() < 1e-9);
        let t0 = app.t;
        for _ in 0..10 {
            let _ = app.tick(0.010, (1280.0, 800.0), 2.0);
        }
        let advanced = app.t - t0;
        assert!(
            (advanced - 0.10 * 1.5625).abs() < 1e-6,
            "clock should run at 1.5625×: advanced {advanced:.5}"
        );
        app.key(Key::Char('m'));
        app.key(Key::Char('\\'));
        assert!((app.speed - 1.0).abs() < 1e-9);
        assert_eq!(app.videos.len(), 2, "mask mode retains speed reset");
    }

    /// The `GLOBAL` rows of `crate::shortcuts`, checked against what the
    /// keys do on Sources, Timeline and Process.
    #[test]
    fn shared_keys_mean_the_same_on_every_page() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.started), "playback never started");
        for page in [WorkspacePage::Sources, WorkspacePage::Timeline, WorkspacePage::Process] {
            app.select_workspace_mode(page);
            let _ = app.tick(0.0, (1280.0, 800.0), 2.0);
            assert_eq!(app.workspace_mode(), page);
            let playing = app.playing;
            app.key(Key::Space);
            assert_eq!(app.playing, !playing, "Space plays / pauses on {page:?}");
            app.key(Key::Space);
            app.key(Key::Char(']'));
            assert!(app.speed > 1.0, "] is faster on {page:?}");
            app.key(Key::Char('\\'));
            assert!((app.speed - 1.0).abs() < 1e-9, "\\ resets speed on {page:?}");
            app.key(Key::Backspace);
            assert_eq!(app.videos.len(), 2, "⌫ closes nothing on {page:?}");
            app.key(Key::Char('?'));
            assert!(app.shortcut_sheet, "? shows the sheet on {page:?}");
            let mut items = Vec::new();
            app.draw_shortcut_sheet(&mut items, (1280.0, 800.0));
            assert!(items.iter().any(|i| matches!(i, Item::Text(t) if t.text == "Play / pause")));
            app.key(Key::Escape);
            assert!(!app.shortcut_sheet);
            assert_eq!(app.workspace_mode(), page, "the Esc that closes the sheet does nothing else");
        }
        // The arrows step a frame on Sources too (they used to seek a second).
        app.select_workspace_mode(WorkspacePage::Sources);
        app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(5), |a| a.videos.iter().all(|v| v.delivered)));
        let t = app.t;
        app.key(Key::Right);
        assert!(app.t > t && app.t - t < 1.5 / app.fps, "→ steps one frame: {t} → {}", app.t);
    }

    #[test]
    fn an_edit_the_file_already_holds_is_not_unsaved() {
        use crate::processor_gui::ClipStatus;
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 1);
        app.videos[0].input_crop = Some(Crop { x: 0., y: 0., w: 64., h: 64. });
        let (edit, _) = app.metadata_edit_for_active().expect("a crop is a lossless metadata edit");
        assert!(app.can_save_in_place());
        assert!(matches!(app.source_clip_status(0), ClipStatus::Copy));
        // Written in place: the file on disk is the edit, so nothing is left to save.
        app.on_disk = Some((app.videos[0].info.path.clone(), edit));
        assert!(app.metadata_edit_for_active().is_none());
        assert!(!app.can_save_in_place());
        assert!(matches!(app.source_clip_status(0), ClipStatus::Unmodified), "back to the plain grey card, no COPY tag");
        // Any further change is unsaved again.
        app.videos[0].input_crop = Some(Crop { x: 0., y: 0., w: 32., h: 32. });
        assert!(app.can_save_in_place());
        assert!(matches!(app.source_clip_status(0), ClipStatus::Copy));
    }

    #[test]
    fn b_follows_a_until_pinned_and_the_pin_survives_a_focus_change() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        app.key(Key::Char('1'));
        assert_eq!(app.b_index(), 1, "B is the clip after A by default");
        app.key(Key::SetB('3'));
        assert_eq!(app.b_index(), 2);
        app.key(Key::Char('2'));
        assert_eq!(app.b_index(), 2, "the pin holds while A moves");
        app.key(Key::SetB('3'));
        assert_eq!(app.b_index(), 2, "unpinned: B follows A again (2 → 3)");
        app.key(Key::Char('3'));
        assert_eq!(app.b_index(), 0, "and wraps");
    }

    #[test]
    fn closing_a_clip_keeps_other_edits_and_undo_reopens_it() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 3);
        // A timeline edit on clip 3.
        app.key(Key::Char('3'));
        app.set_cut_mode(true);
        assert_eq!(app.cut_video, 2);
        app.set_cut_mode(false);
        let path = app.cut.as_ref().unwrap().path.clone();
        // Closing clip 1 keeps clip 3's edit, now in slot 2.
        app.key(Key::Char('1'));
        app.key(Key::Close);
        assert_eq!(app.videos.len(), 2);
        assert_eq!(app.cut_video, 1);
        assert_eq!(app.cut.as_ref().unwrap().path, path);
        assert!(app.edit_history().undo, "Edit > Undo offers the reopen");
        // ⌘Z reopens it in its slot; the edit follows clip 3 back up.
        let spatial = app.closed.last().unwrap().spatial_id;
        app.key(Key::Undo);
        assert_eq!(app.videos.len(), 3);
        assert_eq!(app.active, 0);
        assert_eq!(app.videos[0].spatial_id, spatial);
        assert_eq!(app.cut_video, 2);
        // Closing clip 3 takes its edit along, and undo brings both back.
        app.key(Key::Char('3'));
        app.key(Key::Close);
        assert!(app.cut.is_none());
        app.key(Key::Undo);
        assert_eq!(app.cut_video, 2);
        assert!(app.cut.is_some());
        // Undo also works from the empty window.
        for _ in 0..3 { app.key(Key::Close); }
        assert!(!app.ready());
        app.key(Key::Undo);
        assert!(app.ready());
        assert!(!app.edit_history().undo || !app.closed.is_empty());
    }

    /// R49's test clips (R54 step 4), each a stream whose real frame times the header's
    /// rate does not describe: `drift.mkv` is 25 fps under a 24 fps `DefaultDuration`
    /// (needs `mkvpropedit`), `vfr.mp4` is 30 frames at 30 fps then 15 at 15 fps, and
    /// `offset.mkv` starts its timestamps at 1.5 s. None (skipped) without the tools.
    fn r54_clip(name: &str) -> Option<PathBuf> {
        let ffmpeg = |args: &[&str]| Command::new("ffmpeg").args(["-y", "-v", "error"]).args(args)
            .status().map(|s| s.success()).unwrap_or(false);
        if !ffmpeg(&["-version"]) {
            eprintln!("skipping: ffmpeg not on PATH");
            return None;
        }
        let dir = std::env::temp_dir().join("abner_app_test_r54");
        let _ = std::fs::create_dir_all(&dir);
        let clip = dir.join(name);
        if clip.exists() {
            return Some(clip);
        }
        // Tests that share a clip run in parallel: each builds under its own
        // names and renames into place, so none reads another's half-written file.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let tmp = dir.join(format!("tmp-{unique}-{name}"));
        let tmp_s = tmp.to_str().unwrap();
        let x264 = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"];
        let ok = match name {
            "drift.mkv" => {
                if Command::new("mkvpropedit").arg("--version").output().is_err() {
                    eprintln!("skipping: mkvpropedit not on PATH");
                    return None;
                }
                ffmpeg(&[&["-f", "lavfi", "-i", "testsrc2=duration=2:size=160x90:rate=25"][..], &x264, &["-g", "25", tmp_s]].concat())
                    && Command::new("mkvpropedit").arg(&tmp)
                        .args(["--edit", "track:v1", "--set", "default-duration=41666666"])
                        .output().is_ok_and(|o| o.status.success())
            }
            "vfr.mp4" => ffmpeg(&[&["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30", "-frames:v", "45",
                "-vf", "setpts='if(lt(N,30),N/30,1+(N-30)/15)/TB'", "-fps_mode", "passthrough"][..], &x264, &["-g", "30", tmp_s]].concat()),
            "offset.mkv" => {
                let src = dir.join(format!("offset-src-{unique}.mp4"));
                ffmpeg(&[&["-f", "lavfi", "-i", "testsrc2=duration=2:size=160x90:rate=30"][..], &x264, &["-g", "30", src.to_str().unwrap()]].concat())
                    && ffmpeg(&["-i", src.to_str().unwrap(), "-c", "copy", "-output_ts_offset", "1.5", tmp_s])
                    && { let _ = std::fs::remove_file(&src); true }
            }
            _ => unreachable!("no such R54 clip: {name}"),
        };
        assert!(ok, "failed to generate {name}");
        std::fs::rename(&tmp, &clip).unwrap();
        Some(clip)
    }

    /// The container's video frame times, in presentation order and counted from its
    /// first frame (FilmCraft rebases Matroska to its media origin; MP4 starts at 0).
    fn container_times(clip: &std::path::Path) -> Vec<f64> {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0"])
            .arg(clip)
            .output()
            .expect("ffprobe");
        let mut t: Vec<f64> = String::from_utf8_lossy(&out.stdout).lines()
            .filter_map(|l| l.trim().trim_end_matches(',').parse().ok()).collect();
        t.sort_by(f64::total_cmp);
        let first = t[0];
        t.iter().map(|x| x - first).collect()
    }

    fn paused_app(clips: &[&std::path::Path]) -> App {
        let mut cfg = crate::config::Config::default();
        cfg.playback.start_paused = true;
        let mut app = App::new(clips.iter().map(|c| mk_video(c)).collect(), &cfg);
        app.playing = false;
        assert!(tick_until(&mut app, Duration::from_secs(10), |a| a.videos.iter().all(|v| v.delivered && !v.pending)),
            "the clips never showed a first frame");
        app
    }

    fn settle(app: &mut App) {
        assert!(tick_until(app, Duration::from_secs(5), |a| !a.seek_in_flight() && a.videos.iter().all(|v| !v.pending)),
            "a seek never landed");
    }

    /// Stepping from the first frame to the last visits every frame the container holds,
    /// once each and in order, and after N steps the clock is the container's time for
    /// frame N. A grid built from the header's rate skips or repeats frames on all three.
    #[test]
    fn stepping_visits_every_real_frame_once_at_its_own_time() {
        for name in ["drift.mkv", "vfr.mp4", "offset.mkv"] {
            let Some(clip) = r54_clip(name) else { continue };
            let want = container_times(&clip);
            let mut app = paused_app(&[&clip]);
            app.seek_all(0.0, true);
            settle(&mut app);
            let mut got = vec![app.videos[0].shown_pts];
            for _ in 1..want.len() {
                app.step(1);
                settle(&mut app);
                got.push(app.t);
                assert!((app.videos[0].shown_pts - app.t).abs() < 1e-9, "{name}: the clock adopts the shown frame");
            }
            assert_eq!(got.len(), want.len());
            for (n, (g, w)) in got.iter().zip(&want).enumerate() {
                assert!((g - w).abs() < 2e-6, "{name}: after {n} steps t = {g:.6}, the container's frame {n} is at {w:.6}");
            }
            // Past the last frame, a step stays on it.
            app.step(1);
            settle(&mut app);
            assert!((app.t - want[want.len() - 1]).abs() < 2e-6, "{name}: stepping past the end");
        }
    }

    /// The player's frame count is the container's, not duration × header rate: at open
    /// for MP4, whose sample table is read whole; for a lazily opened Matroska file once its
    /// end has been read (the piecewise grid, R49: before that the count is the header's
    /// estimate, and stepping and seeking are exact wherever the reader has been).
    #[test]
    fn frame_count_is_the_containers() {
        for name in ["drift.mkv", "vfr.mp4", "offset.mkv"] {
            let Some(clip) = r54_clip(name) else { continue };
            let want = container_times(&clip);
            let mut app = paused_app(&[&clip]);
            if name.ends_with(".mp4") {
                assert_eq!(app.videos[0].player.frame_count(), Some(want.len() as u64), "{name} at open");
            }
            app.seek_all(want[want.len() - 1], true);
            settle(&mut app);
            assert_eq!(app.videos[0].player.frame_count(), Some(want.len() as u64), "{name} once its end is read");
        }
    }

    /// An exact seek lands on the same frame whether or not that part of the file has been
    /// read: on a lazily indexed Matroska file, the first seek into an unread part must not
    /// be named on the header rate's guess (it landed a frame off).
    #[test]
    fn exact_seeks_land_alike_cold_and_warm() {
        for name in ["drift.mkv", "vfr.mp4", "offset.mkv"] {
            let Some(clip) = r54_clip(name) else { continue };
            let want = container_times(&clip);
            for target in [0.5, 1.0, 1.43, 1.85, 1.93, 1.97] {
                let mut app = paused_app(&[&clip]);
                app.seek_all(target, true);
                settle(&mut app);
                let cold = app.videos[0].shown_pts;
                app.seek_all(0.0, true);
                settle(&mut app);
                app.seek_all(target, true);
                settle(&mut app);
                let warm = app.videos[0].shown_pts;
                assert!((cold - warm).abs() < 2e-6, "{name} at {target}: cold {cold:.6}, warm {warm:.6}");
                // The first frame at or after the target, less a quarter period.
                let k = want.iter().position(|&x| x >= target - 0.25 * (want[1] - want[0]).min(want[want.len() - 1] - want[want.len() - 2]) - 1e-6)
                    .unwrap_or(want.len() - 1);
                assert!((cold - want[k]).abs() < 2e-6, "{name} at {target}: landed {cold:.6}, want {:.6}", want[k]);
            }
        }
    }

    /// Two clips whose real rates differ (25 fps under a 24 fps header, and 30 then 15
    /// fps) stay within a frame of each other at the same clock: each shows one of its own
    /// frames, no more than its own period from the clock.
    #[test]
    fn clips_of_different_real_rates_stay_within_a_frame() {
        let (Some(drift), Some(vfr)) = (r54_clip("drift.mkv"), r54_clip("vfr.mp4")) else { return };
        let times = [container_times(&drift), container_times(&vfr)];
        let mut app = paused_app(&[&drift, &vfr]);
        for target in [0.3, 0.97, 1.0, 1.21, 1.5, 1.79, 1.9] {
            app.seek_all(target, true);
            settle(&mut app);
            let t = app.t;
            for (i, v) in app.videos.iter().enumerate() {
                let own = &times[i];
                let k = own.iter().position(|&x| (x - v.shown_pts).abs() < 2e-6)
                    .unwrap_or_else(|| panic!("clip {i} at {t:.4} shows {:.6}, not one of its frames", v.shown_pts));
                let period = own.get(k + 1).map_or(own[k] - own[k - 1], |next| next - own[k]);
                assert!((v.shown_pts - t).abs() <= period + 1e-6, "clip {i} at {t:.4} shows {:.6}, more than a frame away", v.shown_pts);
            }
            let (a, b) = (app.videos[0].shown_pts, app.videos[1].shown_pts);
            assert!((a - b).abs() < 1.0 / 15.0 + 1e-6, "at {t:.4}: {a:.4} vs {b:.4}");
        }
    }

    /// Pause, framestep forward twice and back once: the master clock must
    /// land one frame period over from where it started, adopted from the
    /// decoder's true pts (not accumulated float targets).
    #[test]
    fn framestep_moves_one_frame_and_adopts_true_pts() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip, 2);
        assert!(
            tick_until(&mut app, Duration::from_secs(10), |a| a.started && a.t > 0.2),
            "playback never started"
        );
        app.key(Key::Space); // pause
        assert!(!app.playing);
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "streams never settled after pause"
        );
        let t0 = app.t;
        let d = 1.0 / 30.0;
        for _ in 0..2 {
            app.key(Key::Char('.'));
            assert!(
                tick_until(&mut app, Duration::from_secs(5), |a| !a
                    .videos
                    .iter()
                    .any(|v| v.pending)),
                "step frame never arrived"
            );
        }
        assert!(
            (app.t - (t0 + 2.0 * d)).abs() < d * 0.6,
            "two steps should advance ~2 frames: t0 {t0:.4} → {:.4}",
            app.t
        );
        app.key(Key::Char(','));
        assert!(
            tick_until(&mut app, Duration::from_secs(5), |a| !a.videos.iter().any(|v| v.pending)),
            "back-step frame never arrived"
        );
        assert!(
            (app.t - (t0 + d)).abs() < d * 0.6,
            "back-step should return to ~1 frame past t0: t0 {t0:.4} → {:.4}",
            app.t
        );
        // Both streams show the same frame after stepping.
        let (a, b) = (app.videos[0].shown_pts, app.videos[1].shown_pts);
        assert!((a - b).abs() < d * 0.5, "steps desynced the streams: {a:.4} vs {b:.4}");
    }


    #[test]
    fn write_review_blocks_background_and_requires_explicit_replacement() {
        let Some(clip) = test_clip() else { return };
        let mut app = mk_app(&clip,1);
        app.vp = (720.,480.);
        app.videos[0].input_crop = Some(Crop{x:0.,y:0.,w:64.,h:64.});
        app.key(Key::SaveProject);
        let labels = |app:&mut App| app.tick(0.,(720.,480.),1.).items.into_iter().filter_map(|i|
            if let Item::Text(t)=i {Some(t.text)} else {None}).collect::<Vec<_>>();
        let copy=labels(&mut app);
        assert!(copy.iter().any(|s|s.contains("keeps all frames")));
        app.key(Key::Close);
        app.mouse_down(2.,2.);
        assert_eq!(app.videos.len(),1);
        app.mouse_down(130.,110.);
        assert!(labels(&mut app).iter().any(|s|s=="Atomic writes"));
        app.key(Key::Enter);
        assert!(matches!(app.take_cmds().last(),Some(Cmd::ConfirmSaveInPlace(path,crate::media_io::Replacement{remove:false,atomic:true})) if path==&clip));
        assert!(app.source_copy.is_none());
        app.videos[0].info.rotation=Some(90.);
        app.export();
        for x in [130.,250.,370.] {
            app.mouse_down(x,110.);
            assert!(labels(&mut app).iter().any(|s|s=="Video codec"));
        }
        app.key(Key::Escape);
        assert!(app.write_dialog.is_none());
        assert!(!app.export_page.open);
    }

    #[test]
    fn write_review_permanent_trim_and_metadata_copy_are_distinct() {
        let Some(clip) = test_clip() else { return };
        let dir=std::env::temp_dir().join(format!("abner-write-review-{}",std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path=dir.join("input.mp4");
        std::fs::copy(&clip,&path).unwrap();
        let edit=crate::media_io::MetadataEdit{range:(1.,3.),crop:None};
        let dest=crate::media_io::next_save_path(&path).unwrap();
        crate::media_io::save_metadata_copy(&path,edit,dest.clone()).unwrap();
        assert!(dest.exists());
        assert!(crate::media_io::save_metadata_copy(&path,edit,dest).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),std::fs::read(&clip).unwrap());
        crate::media_io::replace_edit(&path,edit,crate::media_io::Replacement{remove:true,atomic:true}).unwrap();
        std::fs::copy(&clip, &path).unwrap();
        crate::media_io::replace_edit(&path,edit,crate::media_io::Replacement{remove:true,atomic:false}).unwrap();
        assert!((probe::probe(&path).unwrap().duration-2.).abs()<0.01);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn write_review_indirect_copy_repairs_the_actual_cut() {
        let Some(clip)=test_clip() else { return };
        let mut app=mk_app(&clip,1);
        app.set_cut_mode(true);
        assert!(tick_until(&mut app,Duration::from_secs(5),|a| !a.cut.as_ref().unwrap().scanning()));
        app.cut.as_mut().unwrap().restore(&[(1.2,4.)],&[],&[],None);
        app.copy_source();
        assert!(tick_until(&mut app,Duration::from_secs(5),|a|{
            let mut items=Vec::new();
            a.write_dialog.as_ref().unwrap().draw(&mut items,a.vp);
            items.iter().any(|i|matches!(i,Item::Text(t) if t.text=="Indirect copy" && t.color==hex_color(0xf4f3ed)))
        }));
        let d=app.write_dialog.as_mut().unwrap();
        d.name=format!("indirect-{}.mp4",std::process::id());
        app.mouse_down(680.,270.);
        app.key(Key::Enter);
        assert!(tick_until(&mut app,Duration::from_secs(15),|a|a.source_copy.is_none()));
        let cmds=app.take_cmds();
        let dest=cmds.iter().find_map(|c|if let Cmd::OpenExportAsSource(p)=c{Some(p)}else{None}).expect("copy result");
        assert!((probe::probe(dest).unwrap().duration-2.8).abs()<0.01);
        std::fs::remove_file(dest).unwrap();
    }
