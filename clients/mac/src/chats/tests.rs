use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Point, TestAppContext, WindowBounds,
    WindowOptions, point, px, size, test::TestWindowExt as _,
};
use renoa_protocol::{
    CommandId, CommandInput, ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId,
    ExecutionTerminal, LiveActivity, TargetRef,
};
use renoa_rcp_wire::{NodeId, TargetSummary, TaskEvent, TaskEventId, TaskEventKind};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Chats, overlay::Up};
use crate::{
    chat::{Speaker, app_chat_task_id},
    face::look::PLAIN,
    link::{Command, StopOutcome, StopProblem, Update},
    notice::{HeldLink, SetupLink, SetupLinkKind, now_ms},
    test_events::{MINUTE_MS, executed, said},
};

type Opened = (
    AnyWindowHandle,
    Entity<Chats>,
    mpsc::UnboundedReceiver<Command>,
    mpsc::UnboundedSender<Update>,
);

fn open(cx: &mut TestAppContext) -> Opened {
    cx.update(gpui_kit::init);
    cx.update(super::keys::bind);
    let (commands, asked) = mpsc::unbounded_channel();
    let (updates, received) = mpsc::unbounded_channel();
    let (window, chats) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(600.)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| {
                    let mut chats = Chats::new(commands, received, "Test Mac".into(), window, cx);
                    // These tests are about the chats, so one shows rather
                    // than Home.
                    chats.on_home = false;
                    chats
                })
            },
        )
        .expect("open a window")
    });
    (window, chats, asked, updates)
}

/// The next command about the chats, past Home's reads of the Host.
fn chat_command(
    asked: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<Command, mpsc::error::TryRecvError> {
    loop {
        match asked.try_recv()? {
            Command::Host(_) => {}
            command => return Ok(command),
        }
    }
}

fn agent(node_id: NodeId, name: &str) -> TargetSummary {
    TargetSummary {
        node_id,
        target: TargetRef::new(name.to_lowercase()),
        name: name.to_owned(),
        purpose: None,
        primary: false,
    }
}

#[gpui_kit::test]
fn the_chats_follow_the_first_agent_show_its_turn_and_send_what_the_owner_types(
    cx: &mut TestAppContext,
) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).unwrap();
    updates
        .send(Update::Agents(vec![TargetSummary {
            node_id,
            target: TargetRef::new("renoa"),
            name: "Renoa".to_owned(),
            purpose: None,
            primary: false,
        }]))
        .unwrap();
    cx.run_until_parked();
    let Ok(Command::Follow {
        task_id: followed,
        after: None,
        ..
    }) = chat_command(&mut asked)
    else {
        panic!("the first agent's chat is followed from its start");
    };
    assert_eq!(followed, task_id);

    updates
        .send(Update::Events(vec![
            said(task_id, 0, CommandInput::from_text("What's for dinner?")),
            executed(task_id, 1, ExecutionEventKind::TurnStarted),
        ]))
        .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| {
        assert_eq!(chats.rows(), 2, "the owner's line, then the agent at work");
    });
    updates
        .send(Update::Events(vec![executed(
            task_id,
            2,
            ExecutionEventKind::AssistantMessage {
                text: "Pasta.".to_owned(),
                note: false,
            },
        )]))
        .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        let lines = chats.transcripts[&task_id].lines();
        assert_eq!(
            lines
                .iter()
                .map(|line| (line.speaker.clone(), line.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (Speaker::Owner, "What's for dinner?"),
                (Speaker::Agent, "Pasta.")
            ]
        );
        assert_eq!(chats.scroller.read(cx).item_count(), 3);
    });
    updates
        .send(Update::Events(vec![executed(
            task_id,
            3,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        )]))
        .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert_eq!(
            chats.scroller.read(cx).item_count(),
            2,
            "the working row goes once the agent is done"
        );
    });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("composer", cx);
        window.input("Make it vegetarian", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Ok(Command::Send {
        task_id: sent_to,
        text,
        steer: true,
        sent: None,
        ..
    }) = chat_command(&mut asked)
    else {
        panic!("Enter sends the message to join any running turn");
    };
    assert_eq!((sent_to, text.as_str()), (task_id, "Make it vegetarian"));
    chats.read_with(cx, |chats, cx| {
        assert!(chats.composer.read(cx).value().is_empty())
    });

    cx.update_window(window, |_, window, cx| {
        window.input("Then a dessert", cx);
        window.press("ctrl-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Ok(Command::Send {
        text,
        steer: false,
        sent: None,
        ..
    }) = chat_command(&mut asked)
    else {
        panic!("Ctrl+Enter sends the message to wait for its own turn");
    };
    assert_eq!(text, "Then a dessert");
}

#[gpui_kit::test]
fn each_chat_keeps_its_own_draft_and_a_refused_message_returns_to_its_chat(
    cx: &mut TestAppContext,
) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let (cook, shopper) = (agent(node_id, "Cook"), agent(node_id, "Shopper"));
    let cook_chat = app_chat_task_id(node_id, "cook");
    let shopper_chat = app_chat_task_id(node_id, "shopper");
    updates
        .send(Update::Agents(vec![cook.clone(), shopper.clone()]))
        .unwrap();
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}
    let composer = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, cx| chats.composer.read(cx).value().to_string())
    };
    let select = |index: usize, cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            chats.update(cx, |chats, cx| chats.select(index, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
    };

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("composer", cx);
        window.input("half a thought", cx);
    })
    .unwrap();
    select(1, cx);
    assert_eq!(composer(cx), "", "the shopper's chat has no draft");
    updates
        .send(Update::NotSent {
            task_id: cook_chat,
            text: "lost".to_owned(),
        })
        .unwrap();
    updates
        .send(Update::NotSent {
            task_id: shopper_chat,
            text: "Buy milk".to_owned(),
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        composer(cx),
        "Buy milk",
        "the refused message comes back to its chat"
    );
    chats.read_with(cx, |chats, _| assert!(chats.unsent.contains(&shopper_chat)));

    select(0, cx);
    assert_eq!(
        composer(cx),
        "lost half a thought",
        "a refused message comes back ahead of the owner's draft"
    );

    while chat_command(&mut asked).is_ok() {}
    // The cook goes offline and the list comes back without it.
    updates.send(Update::Agents(vec![shopper])).unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| {
        assert_eq!(
            chats.chosen_task(),
            Some(cook_chat),
            "the open chat stays open"
        );
    });
    assert!(
        chat_command(&mut asked).is_err(),
        "no other chat was opened"
    );
}

#[gpui_kit::test]
fn what_the_owner_types_waits_while_renoa_is_away(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("composer", cx);
        window.input("Early thought", cx);
    })
    .unwrap();
    updates
        .send(Update::Agents(vec![agent(NodeId::new(), "Cook")]))
        .unwrap();
    cx.run_until_parked();
    let composer = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, cx| chats.composer.read(cx).value().to_string())
    };
    assert_eq!(composer(cx), "Early thought", "the first chat keeps it");
    while chat_command(&mut asked).is_ok() {}

    updates.send(Update::Linked(false)).unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.click("composer", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        chat_command(&mut asked).is_err(),
        "nothing is sent while offline"
    );
    assert_eq!(
        composer(cx),
        "Early thought",
        "the text waits in the composer"
    );
}

#[gpui_kit::test]
fn a_chat_shows_what_its_agent_is_for_until_something_is_said(cx: &mut TestAppContext) {
    let (_window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "ada");
    updates
        .send(Update::Agents(vec![agent(node_id, "Ada")]))
        .unwrap();
    updates
        .send(Update::Purpose {
            node_id,
            target: "ada".to_owned(),
            purpose: "Plans dinners".to_owned(),
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        chats.read_with(cx, |chats, _| chats.preview(task_id)),
        "Plans dinners"
    );

    updates
        .send(Update::Events(vec![said(
            task_id,
            0,
            CommandInput::from_text("Tacos tonight?"),
        )]))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        chats.read_with(cx, |chats, _| chats.preview(task_id)),
        "Tacos tonight?"
    );
}

#[gpui_kit::test]
fn each_agent_wears_its_look_and_the_main_agent_is_marked(cx: &mut TestAppContext) {
    const ADA: &str = "1b4e28ba-2fa1-11d2-883f-0016d3cca427";
    const BO: &str = "6fa459ea-ee8a-3ca4-894e-db77e160355e";
    let (_window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    let listed = |id: &str, name: &str| TargetSummary {
        node_id,
        target: TargetRef::new(format!("agent:{id}")),
        name: name.to_owned(),
        purpose: None,
        primary: false,
    };
    let (ada, bo) = (listed(ADA, "Ada"), listed(BO, "Bo"));
    updates
        .send(Update::Agents(vec![ada.clone(), bo.clone()]))
        .unwrap();
    updates
        .send(Update::Look {
            node_id,
            target: format!("agent:{ADA}"),
            look: PLAIN,
        })
        .unwrap();
    cx.run_until_parked();
    let faces = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| (chats.face(&ada), chats.face(&bo)))
    };
    assert_eq!(
        faces(cx),
        ((Some(PLAIN), true), (None, false)),
        "the first listed stands in before the Host names one"
    );

    updates
        .send(Update::Main(Some(Uuid::parse_str(BO).unwrap())))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(faces(cx), ((Some(PLAIN), false), (None, true)));

    updates.send(Update::Main(Some(Uuid::new_v4()))).unwrap();
    cx.run_until_parked();
    assert_eq!(
        faces(cx),
        ((Some(PLAIN), true), (None, false)),
        "one named but not listed leaves the first to stand in"
    );
}

#[gpui_kit::test]
fn home_shows_first_with_the_keys_and_a_chat_opened_from_the_side_is_ready_to_type(
    cx: &mut TestAppContext,
) {
    use gpui_kit::Focusable as _;

    use crate::sheets::Page;

    let (window, chats, _asked, updates) = open(cx);
    chats.update(cx, |chats, _| chats.on_home = true);
    let node_id = NodeId::new();
    updates
        .send(Update::Agents(vec![
            agent(node_id, "Cook"),
            agent(node_id, "Shopper"),
        ]))
        .unwrap();
    cx.run_until_parked();
    let focused = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            let chats = chats.read(cx);
            let typing = chats.composer.read(cx).focus_handle(cx).is_focused(window);
            (chats.on_home, chats.home_focus.is_focused(window), typing)
        })
        .unwrap()
    };
    let up = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| chats.sheet.as_ref().map(|shown| shown.up))
    };
    let press = |keys: &'static str, cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.press(keys, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    assert_eq!(
        focused(cx),
        (true, true, false),
        "Home has the keys from launch"
    );
    press(crate::chats::keys::command!("shift-r"), cx);
    assert_eq!(
        up(cx),
        Some(Up::Sheet(Page::Routines)),
        "the keys work on Home"
    );
    press("escape", cx);
    assert_eq!(up(cx), None);
    assert_eq!(
        focused(cx),
        (true, true, false),
        "closing gives Home the keys back"
    );

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("agent", 1usize), cx);
        window.input("Oat milk", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        focused(cx),
        (false, false, true),
        "the chat is ready to type"
    );
    chats.read_with(cx, |chats, cx| {
        assert_eq!(
            chats.chosen.as_ref().map(|chosen| chosen.name.as_ref()),
            Some("Shopper")
        );
        assert_eq!(chats.composer.read(cx).value().as_ref(), "Oat milk");
    });
    press(crate::chats::keys::command!("0"), cx);
    assert_eq!(focused(cx), (true, true, false), "⌘0 goes Home");
    press(crate::chats::keys::command!("1"), cx);
    assert_eq!(focused(cx), (false, false, true));
    chats.read_with(cx, |chats, _| {
        assert_eq!(
            chats.chosen.as_ref().map(|chosen| chosen.name.as_ref()),
            Some("Cook")
        );
    });
}

#[gpui_kit::test]
fn an_agents_page_opens_from_its_chat_and_leads_to_its_chat_and_the_apps(cx: &mut TestAppContext) {
    use crate::{
        link::host::Answer,
        sheets::{Page, profile::Profile},
    };

    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let chef = format!("agent:{}", Uuid::from_u128(0xc1));
    let task_id = app_chat_task_id(node_id, &chef);
    updates
        .send(Update::Agents(vec![
            agent(node_id, "Cook"),
            TargetSummary {
                node_id,
                target: TargetRef::new(chef.clone()),
                name: "Chef".to_owned(),
                purpose: None,
                primary: false,
            },
        ]))
        .unwrap();
    updates
        .send(Update::Purpose {
            node_id,
            target: chef.clone(),
            purpose: "Plans dinners.".to_owned(),
        })
        .unwrap();
    cx.run_until_parked();
    let up = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| chats.sheet.as_ref().map(|shown| shown.up))
    };
    let mut act = |act: &dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App),
                   cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        loop {
            cx.run_until_parked();
            let mut served = false;
            while let Ok(command) = asked.try_recv() {
                if let Command::Host(call) = command {
                    served = true;
                    let said = match call.path.as_str() {
                        "/v1/host" => r#"{"automations":[]}"#,
                        "/v1/host/feed" => r#"{"today":"","items":[]}"#,
                        path if path.ends_with("/apps") => r#"{"apps":[]}"#,
                        _ => r#"{"created_at_ms":0,"operational":{}}"#,
                    };
                    let _ = call.answered.send(Answer::Said(said.to_owned()));
                }
            }
            if !served {
                break;
            }
        }
    };
    act(&|window, cx| window.click(("agent", 0usize), cx), cx);
    act(
        &|window, cx| window.press(crate::chats::keys::command!("i"), cx),
        cx,
    );
    assert_eq!(up(cx), None, "the first agent is not one of the Host's");
    act(&|window, cx| window.click("about", cx), cx);
    assert_eq!(up(cx), None, "nor is its name a way to a page");
    act(&|window, cx| window.click(("agent", 1usize), cx), cx);
    act(
        &|window, cx| window.press(crate::chats::keys::command!("i"), cx),
        cx,
    );
    assert_eq!(up(cx), Some(Up::Profile(task_id)), "⌘I opens it");
    let purpose = chats.read_with(cx, |chats, cx| {
        let shown = chats.sheet.as_ref().expect("a sheet");
        let profile = shown.view.clone().downcast::<Profile>().expect("the page");
        profile.read(cx).purpose().cloned()
    });
    assert_eq!(
        purpose.as_deref(),
        Some("Plans dinners."),
        "what the chats know it is for"
    );
    act(&|window, cx| window.click("manage-apps", cx), cx);
    assert_eq!(up(cx), Some(Up::Sheet(Page::Apps)), "Manage opens Apps");
    act(&|window, cx| window.press("escape", cx), cx);
    act(&|window, cx| window.click("about", cx), cx);
    assert_eq!(
        up(cx),
        Some(Up::Profile(task_id)),
        "so does its name at the top"
    );
    act(&|window, cx| window.click("all-routines", cx), cx);
    assert_eq!(
        up(cx),
        Some(Up::Sheet(Page::Routines)),
        "All routines opens Routines"
    );
    act(
        &|window, cx| window.press(crate::chats::keys::command!("0"), cx),
        cx,
    );
    act(
        &|window, cx| window.press(crate::chats::keys::command!("i"), cx),
        cx,
    );
    assert_eq!(up(cx), None, "Home has no agent to show");
    act(&|window, cx| window.click(("agent", 1usize), cx), cx);
    act(
        &|window, cx| window.press(crate::chats::keys::command!("i"), cx),
        cx,
    );
    act(&|window, cx| window.click("message", cx), cx);
    chats.read_with(cx, |chats, _| {
        assert!(chats.sheet.is_none());
        assert_eq!(
            chats.chosen.as_ref().map(|chosen| chosen.task_id),
            Some(task_id)
        );
    });
}

#[gpui_kit::test]
fn each_key_settings_lists_does_what_it_says(cx: &mut TestAppContext) {
    use crate::{
        chats::keys::AboutAgent,
        sheets::{Page, settings::SHORTCUTS},
    };

    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    let chef = format!("agent:{}", Uuid::from_u128(0xc1));
    let chef_chat = app_chat_task_id(node_id, &chef);
    updates
        .send(Update::Agents(vec![
            TargetSummary {
                node_id,
                target: TargetRef::new(chef.clone()),
                name: "Chef".to_owned(),
                purpose: None,
                primary: false,
            },
            agent(node_id, "Cook"),
        ]))
        .unwrap();
    cx.run_until_parked();
    let act = |act: &dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App), cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // Where the owner is: Home, the sheet or page that is up, the jump box,
    // and the chat that is open.
    let at = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| {
            (
                chats.on_home,
                chats.sheet.as_ref().map(|shown| shown.up),
                chats.jumping.is_some(),
                chats.chosen.as_ref().map(|chosen| chosen.name.to_string()),
            )
        })
    };
    let pressed = |keys: &str| match keys {
        "⌘K" => crate::chats::keys::command!("k"),
        "⌘0" => crate::chats::keys::command!("0"),
        "⌘I" => crate::chats::keys::command!("i"),
        "⌘1 – ⌘9" => crate::chats::keys::command!("1"),
        "⌘⇧R" => crate::chats::keys::command!("shift-r"),
        "⌘⇧M" => crate::chats::keys::command!("shift-m"),
        "⌘⇧A" => crate::chats::keys::command!("shift-a"),
        "⌘," => crate::chats::keys::command!(","),
        "⌘B" => crate::chats::keys::command!("b"),
        "⌘D" => crate::chats::keys::command!("d"),
        "⌃Tab" => "ctrl-tab",
        "Esc" => "escape",
        other => panic!("Settings lists {other}, which this test does not press"),
    };
    let chat = |name: &str| Some(name.to_owned());
    for (what, keys) in SHORTCUTS {
        // The size keys are the View menu's, answered by the window around
        // the chats: `menus.rs` presses them.
        if matches!(what, "Bigger" | "Smaller" | "Actual size") {
            continue;
        }
        // From Chef's chat, ready to type; Esc from over a sheet.
        act(&|window, cx| window.click(("agent", 0usize), cx), cx);
        if what == "Show or hide sidebar" {
            let open = |cx: &mut TestAppContext| chats.read_with(cx, |chats, _| chats.sidebar_open);
            assert!(open(cx));
            act(&|window, cx| window.press(pressed(keys), cx), cx);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            assert!(!open(cx), "{what}: {keys} collapses the sidebar");
            act(&|window, cx| window.press(pressed(keys), cx), cx);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            assert!(open(cx), "{what}: {keys} brings it back");
            continue;
        }
        if what == "Dictate" {
            updates.send(Update::Linked(true)).unwrap();
            cx.run_until_parked();
            let active =
                |cx: &mut TestAppContext| chats.read_with(cx, |chats, _| chats.dictation.active());
            assert!(!active(cx));
            act(&|window, cx| window.press(pressed(keys), cx), cx);
            assert!(active(cx), "{what}: {keys} starts dictation");
            act(&|window, cx| window.press("escape", cx), cx);
            assert!(!active(cx), "Esc cancels pending dictation");
            continue;
        }
        if what == "Close a sheet" {
            act(
                &|window, cx| window.press(crate::chats::keys::command!("shift-m"), cx),
                cx,
            );
        }
        let expected = match what {
            "Jump to an agent or page" => (false, None, true, chat("Chef")),
            "Home" => (true, None, false, chat("Chef")),
            "About the agent you're talking to" => {
                (false, Some(Up::Profile(chef_chat)), false, chat("Chef"))
            }
            "Open the first nine agents" => {
                act(&|window, cx| window.click(("agent", 1usize), cx), cx);
                (false, None, false, chat("Chef"))
            }
            // Chef, then Cook, opened: Ctrl+Tab shows the switcher and stays
            // on Cook until Ctrl comes up, which this test never lets it do.
            "Switch between open chats" => {
                act(&|window, cx| window.click(("agent", 1usize), cx), cx);
                (false, None, false, chat("Cook"))
            }
            "Close a sheet" => (false, None, false, chat("Chef")),
            page => {
                let page = Page::ALL
                    .into_iter()
                    .find(|listed| listed.title() == page)
                    .unwrap_or_else(|| panic!("no page named {page}"));
                (false, Some(Up::Sheet(page)), false, chat("Chef"))
            }
        };
        act(&|window, cx| window.press(pressed(keys), cx), cx);
        assert_eq!(at(cx), expected, "{what}: {keys}");
        act(&|window, cx| window.press("escape", cx), cx);
    }
    for page in Page::ALL {
        assert!(
            SHORTCUTS
                .iter()
                .any(|(what, keys)| *what == page.title() && *keys == page.keys()),
            "{} shows its keys in Settings",
            page.title()
        );
    }

    // The keys reach the chats from Home and from the jump box's own field.
    act(
        &|window, cx| window.press(crate::chats::keys::command!("0"), cx),
        cx,
    );
    act(
        &|window, cx| window.press(crate::chats::keys::command!("shift-r"), cx),
        cx,
    );
    assert_eq!(
        at(cx),
        (true, Some(Up::Sheet(Page::Routines)), false, chat("Chef"))
    );
    act(&|window, cx| window.press("escape", cx), cx);
    act(
        &|window, cx| window.press(crate::chats::keys::command!("k"), cx),
        cx,
    );
    act(
        &|window, cx| window.press(crate::chats::keys::command!("0"), cx),
        cx,
    );
    assert_eq!(
        at(cx),
        (true, None, false, chat("Chef")),
        "from the jump box"
    );

    // About This Agent is there only while a page can open.
    let about = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.is_action_available(&AboutAgent, cx)
        })
        .unwrap()
    };
    assert!(!about(cx), "not on Home");
    act(&|window, cx| window.click(("agent", 1usize), cx), cx);
    assert!(!about(cx), "not for an agent that is not the Host's");
    act(&|window, cx| window.click(("agent", 0usize), cx), cx);
    assert!(about(cx));
}

#[gpui_kit::test]
fn the_wheel_over_a_sheet_leaves_the_chat_behind_it_alone(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, MouseMoveEvent, ScrollDelta, ScrollEvent, point};

    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    updates
        .send(Update::Agents(vec![agent(node_id, "Chef")]))
        .unwrap();
    // A chat long enough to scroll.
    let task_id = app_chat_task_id(node_id, "chef");
    for at in 0..40 {
        updates
            .send(Update::Events(vec![said(
                task_id,
                at,
                CommandInput::from_text("A line long enough to take some room in the chat."),
            )]))
            .unwrap();
    }
    cx.run_until_parked();
    let act = |act: &dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App), cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // The wheel turned over the middle of the chat, where a sheet sits.
    let wheel = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        let position = point(px(600.), px(300.));
        window.dispatch_event(
            MouseMoveEvent {
                position,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        let delta = ScrollDelta::Pixels(point(px(0.), px(300.)));
        window.dispatch_event(
            ScrollEvent {
                position,
                delta,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    };
    let scrolled_up = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, cx| chats.scroller.read(cx).is_scrolled_up())
    };
    act(&|window, cx| window.click(("agent", 0usize), cx), cx);
    act(&wheel, cx);
    assert!(
        scrolled_up(cx),
        "with nothing over it, the wheel scrolls the chat"
    );
    act(
        &|window, cx| {
            chats.update(cx, |chats, cx| {
                chats
                    .scroller
                    .update(cx, |scroller, cx| scroller.scroll_to_end(cx))
            });
            let _ = window;
        },
        cx,
    );
    assert!(!scrolled_up(cx));

    act(
        &|window, cx| window.press(crate::chats::keys::command!(","), cx),
        cx,
    );
    act(&wheel, cx);

    assert!(
        !scrolled_up(cx),
        "the sheet keeps the wheel from the chat behind it"
    );
}

#[gpui_kit::test]
fn sidebar_collapses_and_expands_by_button_and_key(cx: &mut TestAppContext) {
    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    updates
        .send(Update::Agents(vec![agent(node_id, "Chef")]))
        .unwrap();
    cx.run_until_parked();
    let act = |act: &dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App), cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    let open = |cx: &mut TestAppContext| chats.read_with(cx, |chats, _| chats.sidebar_open);

    assert!(open(cx));
    act(&|window, cx| window.click("toggle-sidebar", cx), cx);
    assert!(!open(cx), "clicking the sidebar icon collapses it");
    act(&|window, cx| window.click("toggle-sidebar", cx), cx);
    assert!(open(cx), "clicking the corner icon brings it back");
    act(
        &|window, cx| window.press(crate::chats::keys::command!("b"), cx),
        cx,
    );
    assert!(!open(cx), "⌘B collapses it");
    act(
        &|window, cx| window.press(crate::chats::keys::command!("b"), cx),
        cx,
    );
    assert!(open(cx), "⌘B expands it again");
}

#[gpui_kit::test]
fn the_main_agent_is_pinned_first_even_when_listed_last(cx: &mut TestAppContext) {
    let renoa = Uuid::from_u128(0xa1);
    let chef = Uuid::from_u128(0xb2);
    let scout = Uuid::from_u128(0xc3);
    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    let listed = |id: Uuid, name: &str| TargetSummary {
        node_id,
        target: TargetRef::new(format!("agent:{id}")),
        name: name.to_owned(),
        purpose: None,
        primary: false,
    };
    updates
        .send(Update::Agents(vec![
            listed(chef, "Chef"),
            listed(scout, "Scout"),
            listed(renoa, "Renoa"),
        ]))
        .unwrap();
    updates.send(Update::Main(Some(renoa))).unwrap();
    cx.run_until_parked();

    let names = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| {
            chats
                .agents
                .iter()
                .map(|agent| agent.name.clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(names(cx), ["Renoa", "Chef", "Scout"]);
    assert_eq!(
        chats.read_with(cx, |chats, _| chats
            .chosen
            .as_ref()
            .map(|chosen| chosen.name.as_ref().to_owned())),
        Some("Renoa".to_owned()),
        "the pinned main agent opens first"
    );

    updates
        .send(Update::Agents(vec![
            listed(scout, "Scout"),
            listed(renoa, "Renoa"),
            listed(chef, "Chef"),
        ]))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(names(cx), ["Renoa", "Scout", "Chef"]);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press(crate::chats::keys::command!("2"), cx);
        window.press(crate::chats::keys::command!("1"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        chats.read_with(cx, |chats, _| chats
            .chosen
            .as_ref()
            .map(|chosen| chosen.name.as_ref().to_owned())),
        Some("Renoa".to_owned()),
        "⌘1 reaches the pinned main agent"
    );
}

#[gpui_kit::test]
fn reply_links_open_shared_files_web_urls_show_errors_and_leave_malformed_plain(
    cx: &mut TestAppContext,
) {
    let ok_id = Uuid::new_v4();
    let missing_id = Uuid::new_v4();
    let upper = ok_id.to_string().to_uppercase();

    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).unwrap();
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .unwrap();
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    let messages = [
        format!("[x.png](/s/{ok_id})"),
        format!("[missing.png](/s/{missing_id})"),
        format!("[upper](/s/{upper})"),
        format!("[extra](/s/{ok_id}/extra)"),
        "[bad](/s/not-a-uuid)".to_owned(),
        "[docs](https://example.com/guide)".to_owned(),
    ];
    for (seq, text) in messages.iter().enumerate() {
        updates
            .send(Update::Events(vec![executed(
                task_id,
                seq as u64,
                ExecutionEventKind::AssistantMessage {
                    text: text.clone(),
                    note: false,
                },
            )]))
            .unwrap();
    }
    updates
        .send(Update::Events(vec![executed(
            task_id,
            messages.len() as u64,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        )]))
        .unwrap();
    cx.run_until_parked();

    let click_line = |index: usize, cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click_at(("agent-line", index), point(px(16.), px(10.)), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // 1. Valid `/s/<uuid>` requests a share link for that id and opens `<origin><path>`.
    click_line(0, cx);
    let Ok(Command::ShareLink { share_id, answered }) = chat_command(&mut asked) else {
        panic!("clicking [x.png](/s/<uuid>) requests a share link");
    };
    assert_eq!(share_id, ok_id);
    let expected_url = format!("https://renoa.live/s/{ok_id}?ticket=one-time");
    let _ = answered.send(Some(expected_url.clone()));
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(expected_url.as_str()));

    // 2. Failed request records error inline in place of the link and opens nothing.
    click_line(1, cx);
    let Ok(Command::ShareLink { share_id, answered }) = chat_command(&mut asked) else {
        panic!("clicking [missing.png](/s/<uuid>) requests a share link");
    };
    assert_eq!(share_id, missing_id);
    let _ = answered.send(None);
    cx.run_until_parked();
    assert_eq!(
        cx.opened_url().as_deref(),
        Some(expected_url.as_str()),
        "a failed request must not open a new URL"
    );
    chats.read_with(cx, |chats, _| {
        let failed = &chats.row(1).failed_shares;
        assert!(failed.contains(&missing_id));
        assert_eq!(
            super::thread::links::prepare_reply_markdown(&messages[1], failed),
            "Couldn't open missing.png"
        );
    });
    // Clicking the error text does not send another request.
    click_line(1, cx);
    assert!(chat_command(&mut asked).is_err());

    // 3. Malformed `/s/` links stay plain text and request/open nothing on click.
    for index in [2usize, 3, 4] {
        chats.read_with(cx, |chats, _| {
            let expected = match index {
                2 => "upper",
                3 => "extra",
                _ => "bad",
            };
            assert_eq!(
                super::thread::links::prepare_reply_markdown(
                    &messages[index],
                    &chats.row(index).failed_shares
                ),
                expected
            );
        });
        click_line(index, cx);
        assert!(chat_command(&mut asked).is_err());
        assert_eq!(cx.opened_url().as_deref(), Some(expected_url.as_str()));
    }

    // 4. Ordinary https links still open in the browser.
    click_line(5, cx);
    assert!(chat_command(&mut asked).is_err());
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.com/guide")
    );
}

#[gpui_kit::test]
fn expanded_exchange_reply_opens_shared_file_links(cx: &mut TestAppContext) {
    let (window, _chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let media = TargetRef::new("agent:media");
    let task_id = app_chat_task_id(node_id, media.as_str());
    let _ = updates.send(Update::Linked(true));
    let _ = updates.send(Update::Agents(vec![TargetSummary {
        node_id,
        target: media,
        name: "Media Centre".to_owned(),
        purpose: None,
        primary: false,
    }]));
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    let share_id = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0042);
    let req = crate::test_events::from_agent(
        task_id,
        0,
        "Renoa",
        renoa_protocol::AgentMessageKind::Request,
        "Send the report.",
    );
    let req_cmd = match &req.kind {
        TaskEventKind::CommandSubmitted { command } => command.command_id,
        TaskEventKind::ExecutionEvent { command_id, .. } => *command_id,
    };
    let reply = TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: 1,
        kind: TaskEventKind::ExecutionEvent {
            command_id: req_cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: 1,
                recorded_at_ms: 1_000,
                kind: ExecutionEventKind::AssistantMessage {
                    text: format!("[Report](/s/{share_id})"),
                    note: false,
                },
            },
        },
    };
    let _ = updates.send(Update::Events(vec![req, reply]));
    cx.run_until_parked();

    // Click the compact pill to expand the folded exchange thread, then click the shared link.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.click_at(("agent-exchange", 0usize), point(px(16.), px(10.)), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.click_at(("exchange-reply", 0usize), point(px(16.), px(10.)), cx);
    })
    .unwrap();
    cx.run_until_parked();

    let Ok(Command::ShareLink {
        share_id: requested,
        answered,
    }) = chat_command(&mut asked)
    else {
        panic!("clicking [Report](/s/<uuid>) inside an expanded exchange requests a share link");
    };
    assert_eq!(requested, share_id);
    let expected_url = format!("https://renoa.live/s/{share_id}?ticket=one-time");
    let _ = answered.send(Some(expected_url.clone()));
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(expected_url.as_str()));
}

#[gpui_kit::test]
fn ctrl_tab_walks_only_the_chats_the_owner_opened(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, Modifiers, ModifiersChangedEvent};

    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    updates
        .send(Update::Agents(vec![
            agent(node_id, "Ann"),
            agent(node_id, "Bo"),
            agent(node_id, "Cy"),
            agent(node_id, "Di"),
        ]))
        .unwrap();
    cx.run_until_parked();
    let act = |act: &dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App), cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let ctrl = |control: bool| {
        move |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            let modifiers = Modifiers {
                control,
                ..Modifiers::default()
            };
            window.dispatch_event(
                ModifiersChangedEvent {
                    modifiers,
                    capslock: window.capslock(),
                }
                .to_platform_input(),
                cx,
            );
        }
    };
    let chosen = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| {
            chats.chosen.as_ref().map(|chosen| chosen.name.to_string())
        })
    };

    // Ann, Bo, then Cy; Di is never opened.
    for index in [0usize, 1, 2] {
        act(&|window, cx| window.click(("agent", index), cx), cx);
    }
    // The switcher's marked chat, while it shows.
    let marked = |cx: &mut TestAppContext| {
        chats.read_with(cx, |chats, _| {
            let (opened, at) = chats.recent.walking()?;
            let index = chats.agent_index(opened[at])?;
            Some(chats.agents[index].name.clone())
        })
    };
    act(&ctrl(true), cx);
    for expected in ["Bo", "Ann", "Cy", "Bo"] {
        act(&|window, cx| window.press("ctrl-tab", cx), cx);
        assert_eq!(marked(cx).as_deref(), Some(expected), "Di is skipped");
        assert_eq!(
            chosen(cx).as_deref(),
            Some("Cy"),
            "no switch while Ctrl is held"
        );
    }
    // Letting go opens Bo; one press then marks Cy, and letting go opens it.
    act(&ctrl(false), cx);
    assert_eq!(marked(cx), None, "the switcher closes");
    assert_eq!(chosen(cx).as_deref(), Some("Bo"));
    act(&ctrl(true), cx);
    act(&|window, cx| window.press("ctrl-tab", cx), cx);
    act(&ctrl(false), cx);
    assert_eq!(chosen(cx).as_deref(), Some("Cy"));
    // Esc leaves the switcher where it began.
    act(&ctrl(true), cx);
    act(&|window, cx| window.press("ctrl-tab", cx), cx);
    act(&|window, cx| window.press("ctrl-escape", cx), cx);
    act(&ctrl(false), cx);
    assert_eq!(chosen(cx).as_deref(), Some("Cy"));
}

#[gpui_kit::test]
fn stop_button_cancels_active_turn_even_with_draft_and_surfaces_refusal(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).unwrap();
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .unwrap();
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    // Idle composer shows Send, not Stop.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("send").is_some());
        assert!(window.try_find("stop").is_none());
    })
    .unwrap();

    let running_cmd = CommandId::new();
    let execution_id = ExecutionId::new();
    let exec_cmd = |seq: u64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: running_cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * MINUTE_MS,
                kind,
            },
        },
    };

    updates
        .send(Update::Events(vec![
            said(task_id, 0, CommandInput::from_text("Render clip")),
            exec_cmd(1, ExecutionEventKind::TurnStarted),
        ]))
        .unwrap();
    cx.run_until_parked();

    // Stop replaces the Send button in-place and still works with a draft in the composer.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("composer", cx);
        window.input("Half a follow-up", cx);
        window.render_frame(cx);
        assert!(window.try_find("send").is_none());
        assert!(window.try_find("stop").is_some());
        window.click("stop", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let Ok(Command::Stop {
        task_id: stopped_task,
        command_id: stopped_cmd,
        answered,
    }) = chat_command(&mut asked)
    else {
        panic!("clicking stop must emit Command::Stop");
    };
    assert_eq!((stopped_task, stopped_cmd), (task_id, running_cmd));
    chats.read_with(cx, |chats, _| {
        assert!(chats.stopping.contains(&running_cmd));
    });

    // A refusal surfaces a notice and clears `stopping` so the owner can retry.
    answered.send(Err(StopProblem::Refused)).unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert!(!chats.stopping.contains(&running_cmd));
        assert_eq!(
            chats.stop_notices.get(&task_id).copied(),
            Some("Couldn't stop that turn. Try again.")
        );
        assert_eq!(chats.composer.read(cx).value(), "Half a follow-up");
    });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("stop", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Ok(Command::Stop { answered, .. }) = chat_command(&mut asked) else {
        panic!("retry stop must emit Command::Stop");
    };
    answered.send(Ok(StopOutcome::Requested)).unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| {
        assert!(chats.stopping.contains(&running_cmd));
        assert!(!chats.stop_notices.contains_key(&task_id));
    });

    updates
        .send(Update::Events(vec![exec_cmd(
            2,
            ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Cancelled {
                    reason: "Stopped by owner.".to_owned(),
                },
            },
        )]))
        .unwrap();
    cx.run_until_parked();

    chats.read_with(cx, |chats, cx| {
        assert!(!chats.transcripts[&task_id].working());
        assert!(!chats.stopping.contains(&running_cmd));
        assert!(!chats.stop_notices.contains_key(&task_id));
        assert_eq!(chats.composer.read(cx).value(), "Half a follow-up");
        assert_eq!(chats.scroller.read(cx).item_count(), 1);
    });

    // Once the turn finishes, the button returns to Send.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("send").is_some());
        assert!(window.try_find("stop").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn setup_link_card_connects_dismisses_and_reports_ack_failure(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let future = now_ms() + 300_000;

    updates
        .send(Update::SetupLinks(vec![
            HeldLink {
                notice_id: first_id,
                link: SetupLink {
                    kind: SetupLinkKind::Credentials,
                    label: "Google OAuth".to_owned(),
                    url: "https://renoa.live/setup#v=1&key=secret".to_owned(),
                    expires_at_ms: future,
                },
            },
            HeldLink {
                notice_id: second_id,
                link: SetupLink {
                    kind: SetupLinkKind::Authorization,
                    label: "Gmail".to_owned(),
                    url: "https://accounts.google.com/o/oauth2/auth".to_owned(),
                    expires_at_ms: future,
                },
            },
        ]))
        .unwrap();
    cx.run_until_parked();

    chats.read_with(cx, |chats, _| {
        let (shown, count) = chats.setup_links.current().expect("first card shown");
        assert_eq!(shown.notice_id, first_id);
        assert_eq!(count, 2);
    });

    // Clicking "Not now" acknowledges; a refusal keeps the card with an error.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("setup-link-dismiss", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let Ok(Command::AcknowledgeNotice {
        notice_id,
        answered,
    }) = chat_command(&mut asked)
    else {
        panic!("dismiss must emit Command::AcknowledgeNotice");
    };
    assert_eq!(notice_id, first_id);
    answered.send(false).unwrap();
    cx.run_until_parked();

    chats.read_with(cx, |chats, _| {
        let (shown, _) = chats.setup_links.current().expect("card kept on failure");
        assert_eq!(shown.notice_id, first_id);
        assert!(chats.setup_links.problem_for(first_id).is_some());
    });

    // Clicking "Connect" opens the URL, acknowledges, and advances to the second card.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("setup-link-connect", cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://renoa.live/setup#v=1&key=secret")
    );
    let Ok(Command::AcknowledgeNotice {
        notice_id,
        answered,
    }) = chat_command(&mut asked)
    else {
        panic!("connect must emit Command::AcknowledgeNotice");
    };
    assert_eq!(notice_id, first_id);
    answered.send(true).unwrap();
    cx.run_until_parked();

    chats.read_with(cx, |chats, _| {
        let (shown, count) = chats.setup_links.current().expect("second card shown");
        assert_eq!(shown.notice_id, second_id);
        assert_eq!(count, 1);
    });

    // A failed browser launch keeps the unexpired card, shows an error, and
    // emits NO AcknowledgeNotice.
    chats.update(cx, |chats, _| {
        chats.setup_links.set_opener(|_| false);
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("setup-link-connect", cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert!(
        chat_command(&mut asked).is_err(),
        "failed browser launch must not acknowledge the notice"
    );
    chats.read_with(cx, |chats, _| {
        let (shown, _) = chats
            .setup_links
            .current()
            .expect("card kept on launch failure");
        assert_eq!(shown.notice_id, second_id);
        assert!(chats.setup_links.problem_for(second_id).is_some());
    });
}

#[gpui_kit::test]
fn replay_batch_and_coalesced_updates_notify_once_without_rebuilding_home(cx: &mut TestAppContext) {
    let (_window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let cook = agent(node_id, "Cook");
    let task_id = app_chat_task_id(node_id, "cook");
    updates.send(Update::Agents(vec![cook])).unwrap();
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    let chats_notifies = Rc::new(Cell::new(0_usize));
    let home_notifies = Rc::new(Cell::new(0_usize));
    let chats_hits = Rc::clone(&chats_notifies);
    let home_hits = Rc::clone(&home_notifies);
    let home = chats.read_with(cx, |chats, _| chats.home.clone());
    cx.update(|cx| {
        cx.observe(&chats, move |_, _| {
            chats_hits.set(chats_hits.get() + 1);
        })
        .detach();
        cx.observe(&home, move |_, _| {
            home_hits.set(home_hits.get() + 1);
        })
        .detach();
    });

    // A full multi-turn replay batch notifies `chats` once and leaves `home` alone.
    let cmd = CommandId::new();
    let exec_id = ExecutionId::new();
    let exec = |seq: u64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: exec_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * MINUTE_MS,
                kind,
            },
        },
    };
    updates
        .send(Update::Events(vec![
            said(task_id, 0, CommandInput::from_text("First question")),
            exec(1, ExecutionEventKind::TurnStarted),
            exec(
                2,
                ExecutionEventKind::ToolStarted {
                    call_id: "call-1".to_owned(),
                    name: "lookup".to_owned(),
                    arguments: serde_json::json!({}),
                    activity: Some("Checking pantry".to_owned()),
                },
            ),
            exec(
                3,
                ExecutionEventKind::AssistantMessage {
                    text: "Pasta is ready.".to_owned(),
                    note: false,
                },
            ),
            exec(
                4,
                ExecutionEventKind::ExecutionTerminated {
                    terminal: ExecutionTerminal::Completed,
                },
            ),
        ]))
        .unwrap();
    cx.run_until_parked();

    assert_eq!(chats_notifies.get(), 1);
    assert_eq!(home_notifies.get(), 0);
    chats.read_with(cx, |chats, cx| {
        assert_eq!(chats.scroller.read(cx).item_count(), 2);
        assert_eq!(chats.preview(task_id), "Pasta is ready.");
        assert!(!chats.transcripts[&task_id].working());
    });

    // No-op live frames (such as TextDelta) do not wake GPUI or Home.
    chats_notifies.set(0);
    home_notifies.set(0);
    updates
        .send(Update::Live {
            task_id,
            command_id: cmd,
            activity: LiveActivity::TextDelta {
                sequence: 0,
                text: "chunk".to_owned(),
            },
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(chats_notifies.get(), 0);
    assert_eq!(home_notifies.get(), 0);

    // Bursting several updates before the executor drains coalesces into one notify.
    chats_notifies.set(0);
    home_notifies.set(0);
    updates
        .send(Update::Purpose {
            node_id,
            target: "cook".to_owned(),
            purpose: "Cooks dinner".to_owned(),
        })
        .unwrap();
    updates
        .send(Update::Events(vec![said(
            task_id,
            5,
            CommandInput::from_text("Second question"),
        )]))
        .unwrap();
    updates
        .send(Update::Events(vec![exec(
            6,
            ExecutionEventKind::AssistantMessage {
                text: "Salad too.".to_owned(),
                note: false,
            },
        )]))
        .unwrap();
    cx.run_until_parked();

    assert_eq!(chats_notifies.get(), 1);
    assert_eq!(home_notifies.get(), 0);
    chats.read_with(cx, |chats, cx| {
        assert_eq!(chats.scroller.read(cx).item_count(), 4);
        assert_eq!(chats.preview(task_id), "Salad too.");
    });
}

#[gpui_kit::test]
fn yield_now_returns_pending_once_and_capped_burst_splits_cleanly(cx: &mut TestAppContext) {
    use std::{
        pin::pin,
        task::{Context as TaskContext, Poll, Waker},
    };

    let mut fut = pin!(super::updates::yield_now());
    let waker = Waker::noop();
    let mut task_cx = TaskContext::from_waker(waker);
    assert!(matches!(fut.as_mut().poll(&mut task_cx), Poll::Pending));
    assert!(matches!(fut.as_mut().poll(&mut task_cx), Poll::Ready(())));

    let (_window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let cook = agent(node_id, "Cook");
    let task_id = app_chat_task_id(node_id, "cook");
    updates.send(Update::Agents(vec![cook])).unwrap();
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    let chats_notifies = Rc::new(Cell::new(0_usize));
    let chats_hits = Rc::clone(&chats_notifies);
    cx.update(|cx| {
        cx.observe(&chats, move |_, _| {
            chats_hits.set(chats_hits.get() + 1);
        })
        .detach();
    });

    let total = u64::try_from(super::updates::MAX_UPDATES_PER_TICK + 2).expect("total");
    for seq in 0..total {
        updates
            .send(Update::Events(vec![said(
                task_id,
                seq,
                CommandInput::from_text("burst"),
            )]))
            .unwrap();
    }
    cx.run_until_parked();

    assert_eq!(
        chats_notifies.get(),
        2,
        "hitting MAX_UPDATES_PER_TICK must yield and split into two UI turns"
    );
    chats.read_with(cx, |chats, cx| {
        assert_eq!(
            chats.scroller.read(cx).item_count(),
            super::updates::MAX_UPDATES_PER_TICK + 2
        );
    });
}

#[gpui_kit::test]
fn companion_stage_toggles_pokes_and_previews_voice_moods(cx: &mut TestAppContext) {
    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    updates.send(Update::Linked(true)).unwrap();
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .unwrap();
    cx.run_until_parked();

    // Closed by default.
    chats.read_with(cx, |chats, _| assert!(!chats.companion.is_open()));

    // Clicking "Stage" opens the Companion panel.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("companion-toggle", cx);
    })
    .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert!(chats.companion.is_open());
        assert_eq!(chats.companion_mood(cx), crate::face::Mood::Resting);
    });

    // Clicking the avatar pokes the rig, and clicking Talk previews Talking.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("companion-avatar", cx);
        window.click("stage-talk", cx);
    })
    .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert_eq!(chats.companion_mood(cx), crate::face::Mood::Talking);
    });

    // Clicking Close collapses the panel cleanly.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("companion-close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| assert!(!chats.companion.is_open()));
}

#[gpui_kit::test]
fn multiline_composer_and_verbatim_dictation_follow_the_end(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).expect("send linked");
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .expect("send agents");
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    // Shift+Enter inserts a newline; Enter submits the full multiline draft.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("composer", cx);
        window.input("Line one", cx);
        window.press("shift-enter", cx);
        window.input("Line two", cx);
    })
    .expect("type multiline draft");
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert_eq!(
            chats.composer.read(cx).value().as_ref(),
            "Line one\nLine two"
        );
    });

    cx.update_window(window, |_, window, cx| {
        window.press("enter", cx);
    })
    .expect("submit multiline draft");
    cx.run_until_parked();
    let Ok(Command::Send {
        text, steer: true, ..
    }) = chat_command(&mut asked)
    else {
        panic!("Enter must submit a multiline composer draft");
    };
    assert_eq!(text, "Line one\nLine two");

    // Clicking the mic button requests a Host-minted Vertex token and enters Connecting.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("dictate", cx);
    })
    .expect("click dictate button");
    cx.run_until_parked();
    let mut token_hold = None;
    while let Ok(command) = asked.try_recv() {
        if let Command::Host(call) = command
            && call.path == "/v1/host/dictation/token"
        {
            token_hold = Some(call.answered);
            break;
        }
    }
    assert!(
        token_hold.is_some(),
        "dictation must request POST /v1/host/dictation/token from the Host"
    );

    // Feed live VERBATIM events and verify segment append + end cursor + halo render.
    let generation = chats.read_with(cx, |chats, _| chats.dictation.generation());
    cx.update_window(window, |_, window, cx| {
        chats.update(cx, |chats, cx| {
            assert!(chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Listening,
                window,
                cx,
            ));
            assert!(chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Level(0.65),
                window,
                cx,
            ));
            assert!(chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Committed("First sentence.".to_owned()),
                window,
                cx,
            ));
        });
        // A no-op Forward Delete at the end of the draft must NOT cancel dictation.
        window.press("delete", cx);
        chats.update(cx, |chats, cx| {
            assert!(chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Committed("Second sentence.".to_owned()),
                window,
                cx,
            ));
            assert!(chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Interim("still speaking".to_owned()),
                window,
                cx,
            ));
        });
        window.render_frame(cx);
    })
    .expect("apply dictation events");
    chats.read_with(cx, |chats, cx| {
        let composer = chats.composer.read(cx);
        let expected = "First sentence. Second sentence. still speaking";
        assert_eq!(composer.value().as_ref(), expected);
        assert_eq!(
            composer.cursor(),
            expected.len(),
            "dictation must keep the cursor at the end so multiline input scrolls down"
        );
    });

    // Stopped returns to Idle while keeping the dictated text intact.
    cx.update_window(window, |_, window, cx| {
        chats.update(cx, |chats, cx| {
            assert!(!chats.apply_dictation_event(
                generation,
                task_id,
                crate::dictation::DictationEvent::Stopped,
                window,
                cx,
            ));
        });
        window.render_frame(cx);
    })
    .expect("stop dictation");
    chats.read_with(cx, |chats, cx| {
        assert!(!chats.dictation.active());
        assert_eq!(
            chats.composer.read(cx).value().as_ref(),
            "First sentence. Second sentence. still speaking"
        );
    });
    drop(token_hold);

    // Manually editing the composer while dictating cancels dictation so later
    // transcript events never overwrite the user's edit.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("dictate", cx);
    })
    .expect("restart dictation");
    cx.run_until_parked();
    let mut token_hold_2 = None;
    while let Ok(command) = asked.try_recv() {
        if let Command::Host(call) = command
            && call.path == "/v1/host/dictation/token"
        {
            token_hold_2 = Some(call.answered);
            break;
        }
    }
    let generation_2 = chats.read_with(cx, |chats, _| chats.dictation.generation());
    cx.update_window(window, |_, window, cx| {
        chats.update(cx, |chats, cx| {
            assert!(chats.apply_dictation_event(
                generation_2,
                task_id,
                crate::dictation::DictationEvent::Listening,
                window,
                cx,
            ));
        });
        window.input(" (edited)", cx);
    })
    .expect("type manual edit during dictation");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        chats.update(cx, |chats, cx| {
            assert!(
                !chats.apply_dictation_event(
                    generation_2,
                    task_id,
                    crate::dictation::DictationEvent::Committed("stale chunk".to_owned()),
                    window,
                    cx,
                ),
                "stale dictation events after a manual edit must be ignored"
            );
        });
    })
    .expect("reject stale chunk after manual edit");
    chats.read_with(cx, |chats, cx| {
        assert!(!chats.dictation.active());
        assert_eq!(
            chats.composer.read(cx).value().as_ref(),
            "First sentence. Second sentence. still speaking (edited)"
        );
    });
    drop(token_hold_2);
}

#[gpui_kit::test]
fn dictation_prewarms_token_on_link_and_reuses_it_without_extra_rpc(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    updates.send(Update::Linked(true)).expect("send linked");
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .expect("send agents");
    cx.run_until_parked();

    // Linking must silently pre-warm the dictation token in the background.
    let mut prewarm_reply = None;
    while let Ok(command) = asked.try_recv() {
        if let Command::Host(call) = command
            && call.path == "/v1/host/dictation/token"
        {
            prewarm_reply = Some(call.answered);
            break;
        }
    }
    let prewarm_reply = prewarm_reply.expect("Update::Linked(true) must prewarm dictation token");
    let far_future = u64::try_from(crate::notice::now_ms())
        .unwrap_or(0)
        .saturating_add(60 * 60 * 1000);
    prewarm_reply
        .send(crate::link::host::Answer::Said(
            serde_json::json!({
                "access_token": "ya29.prewarmed",
                "project_id": "renoa-vertex",
                "location": "eu",
                "model": "gemini-transcribe-live-1",
                "ws_url": "http://invalid-scheme-stops-before-mic",
                "expires_at_ms": far_future
            })
            .to_string(),
        ))
        .expect("answer prewarm");
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    // Clicking dictate uses the cached token immediately with ZERO Host token RPCs.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("dictate", cx);
        chats.update(cx, |chats, cx| {
            assert!(
                chats.dictation.active(),
                "dictate click must activate session"
            );
            // Cancel before the foreground task spawns onto the Tokio runtime so
            // GPUI's deterministic TestScheduler stays single-threaded.
            chats.cancel_dictation(cx);
        });
    })
    .expect("click dictate with warm token");
    cx.run_until_parked();
    let mut extra_token_calls = 0usize;
    while let Ok(command) = asked.try_recv() {
        if let Command::Host(call) = command
            && call.path == "/v1/host/dictation/token"
        {
            extra_token_calls += 1;
        }
    }
    assert_eq!(
        extra_token_calls, 0,
        "warm dictation token must skip Host round-trip on click"
    );

    // Disconnecting clears the cached token so reconnect fetches fresh credentials.
    updates.send(Update::Linked(false)).expect("unlink");
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| {
        assert!(
            chats
                .dictation
                .tokens
                .fresh(u64::try_from(crate::notice::now_ms()).unwrap_or(0))
                .is_none(),
            "disconnecting must clear cached dictation token"
        );
    });
}

#[gpui_kit::test]
fn inline_native_visuals_render_charts_pele_diagrams_and_clickable_actions(
    cx: &mut TestAppContext,
) {
    let (window, _chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).expect("send linked");
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .expect("send agents");
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    let visual_reply = concat!(
        "Here is the live overview:\n\n",
        "```renoa-visual\n",
        r#"{"kind":"metrics","title":"Telemetry","items":[{"label":"Credits","value":"$3,254","delta":"-1.4%","tone":"sage","spark":[98,96,94,91]}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"area","title":"Throughput","x":["Mon","Tue","Wed"],"series":[{"name":"Vertex","color":"clay","values":[320,490,610]}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"line","title":"Compare","x":["Mon","Tue","Wed"],"series":[{"name":"Ather","color":"cobalt","values":[304,315,321]},{"name":"Ola","color":"clay","values":[295,302,300]}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"candlestick","title":"Price","candles":[{"label":"D1","open":304,"high":318,"low":301,"close":315},{"label":"D2","open":315,"high":324,"low":311,"close":312}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"bar","title":"Spend","items":[{"label":"Renoa","value":24.1,"color":"clay"},{"label":"Elita","value":13.7,"color":"cobalt"}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"pie","title":"Mix","items":[{"label":"Vertex","value":70,"color":"clay"},{"label":"OpenRouter","value":30,"color":"cobalt"}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"radar","title":"Profile","axes":["Speed","Reasoning","Coding"],"series":[{"name":"Neon","color":"clay","values":[94,92,90]}]}"#,
        "\n```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"sankey","title":"Flow","flows":[{"from":"Vertex","to":"Renoa","value":24.1,"color":"clay"},{"from":"OpenRouter","to":"Elita","value":13.7,"color":"cobalt"}]}"#,
        "\n```\n\n",
        "```diagram\n",
        "flowchart LR\n  A[Desktop] --> B[Host] --> C[Vertex]\n",
        "```\n\n",
        "```renoa-visual\n",
        r#"{"kind":"controls","title":"Next step","actions":[{"label":"Apply cap","send":"Set Vertex cap to $250/mo","primary":true}]}"#,
        "\n```",
    );

    updates
        .send(Update::Events(vec![
            said(task_id, 0, CommandInput::from_text("Show overview")),
            executed(
                task_id,
                1,
                ExecutionEventKind::AssistantMessage {
                    text: visual_reply.to_owned(),
                    note: false,
                },
            ),
            executed(
                task_id,
                2,
                ExecutionEventKind::ExecutionTerminated {
                    terminal: ExecutionTerminal::Completed,
                },
            ),
        ]))
        .expect("send visual reply");
    cx.run_until_parked();

    // Render all 10 inline visuals in one frame, assert every card mounted, and click the action chip.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("agent-stamp", 0usize)).is_none());
        assert!(window.try_find(("agent-stamp", 1usize)).is_some());
        assert!(window.try_find(("copy-reply", 1usize)).is_some());
        for seg in 1..=10 {
            window.find(super::thread::card_element_id(1, seg));
        }
        window.click(super::thread::action_element_id(1, 10, 0), cx);
    })
    .expect("render visuals and click inline action");
    cx.run_until_parked();

    let Ok(Command::Send {
        task_id: sent_to,
        text,
        steer: true,
        sent: None,
        ..
    }) = chat_command(&mut asked)
    else {
        panic!("clicking an inline visual action must send its reply");
    };
    assert_eq!(sent_to, task_id);
    assert_eq!(text, "Set Vertex cap to $250/mo");
}

#[gpui_kit::test]
fn cached_chats_hydrate_immediately_resume_from_cursor_and_recover_from_reset(
    cx: &mut TestAppContext,
) {
    let dir = std::env::temp_dir().join(format!("renoa-chats-cache-test-{}", Uuid::new_v4()));
    let cache = crate::cache::ChatCache::at_dir(dir.clone(), "test-owner".to_owned());
    let agent = agent(NodeId::new(), "Renoa");
    let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
    cache.save_roster(crate::cache::RosterSnapshot {
        agents: vec![agent.clone()],
        main: None,
        purposes: std::collections::HashMap::from([(task_id, "Daily helper".to_owned())]),
        looks: std::collections::HashMap::new(),
    });
    cache.save_transcript(
        task_id,
        crate::cache::TranscriptSnapshot {
            through: 42,
            lines: vec![
                crate::chat::Line {
                    speaker: crate::chat::Speaker::Owner,
                    text: "Earlier question".to_owned(),
                    failed: false,
                    at_ms: Some(1_700_000_000_000),
                    attachments: Vec::new(),
                    trace: Vec::new(),
                    library_updates: Vec::new(),
                },
                crate::chat::Line {
                    speaker: crate::chat::Speaker::Agent,
                    text: "Cached answer".to_owned(),
                    failed: false,
                    at_ms: Some(1_700_000_001_000),
                    attachments: Vec::new(),
                    trace: Vec::new(),
                    library_updates: Vec::new(),
                },
            ],
            working: false,
            active_command: None,
            latest_command: None,
            terminated: Vec::new(),
            request_lines: Vec::new(),
            pending_sends: Vec::new(),
            active_traces: Vec::new(),
        },
    );
    cache.flush();

    cx.update(gpui_kit::init);
    cx.update(super::keys::bind);
    let (commands, mut asked) = mpsc::unbounded_channel();
    let (updates, received) = mpsc::unbounded_channel();
    let cache_for_view = cache.clone();
    let (window, chats) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(600.)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| {
                    Chats::with_cache(
                        commands,
                        received,
                        "PC".into(),
                        Some(cache_for_view),
                        window,
                        cx,
                    )
                })
            },
        )
        .expect("open cached window")
    });
    cx.run_until_parked();

    // Hydrated from disk before any network update arrived.
    chats.read_with(cx, |chats, _| {
        assert_eq!(chats.agents.len(), 1);
        assert_eq!(chats.rows(), 2);
        assert_eq!(chats.transcript().and_then(|t| t.through()), Some(42));
    });
    // Outbound Follow carries the cached cursor so only deltas are requested.
    let Ok(Command::Follow {
        task_id: followed,
        after,
        ..
    }) = chat_command(&mut asked)
    else {
        panic!("cached hydrate must emit Command::Follow");
    };
    assert_eq!(followed, task_id);
    assert_eq!(after, Some(42));

    // Applying a delta event advances the transcript and persists the new cursor.
    updates
        .send(Update::Events(vec![said(
            task_id,
            43,
            CommandInput::from_text("New message"),
        )]))
        .expect("send delta");
    cx.run_until_parked();
    cache.flush();
    assert_eq!(
        cache.load_transcript(task_id).map(|t| t.through),
        Some(43),
        "delta event must persist updated cursor"
    );

    // ResetTask wipes both in-memory transcript and cached disk snapshot.
    updates
        .send(Update::ResetTask(task_id))
        .expect("send reset");
    cx.run_until_parked();
    cache.flush();
    chats.read_with(cx, |chats, _| {
        assert_eq!(chats.rows(), 0);
        assert_eq!(chats.transcript().and_then(|t| t.through()), None);
    });
    assert!(cache.load_transcript(task_id).is_none());

    // Fresh replay from sequence 0 rebuilds cleanly.
    updates
        .send(Update::Events(vec![said(
            task_id,
            0,
            CommandInput::from_text("Rebuilt 0"),
        )]))
        .expect("send rebuilt");
    cx.run_until_parked();
    chats.read_with(cx, |chats, _| {
        assert_eq!(chats.rows(), 1);
        assert_eq!(chats.transcript().and_then(|t| t.through()), Some(0));
    });

    // SignedOut in the same batch as trailing updates must not resurrect wiped cache files.
    updates
        .send(Update::Agents(vec![agent]))
        .expect("send agents");
    updates.send(Update::SignedOut).expect("send signout");
    updates
        .send(Update::Events(vec![said(
            task_id,
            1,
            CommandInput::from_text("After signout"),
        )]))
        .expect("send trailing event");
    cache.forget_all();
    cx.run_until_parked();
    cache.flush();
    assert!(!dir.exists());

    let _ = window;
}

#[gpui_kit::test]
fn work_trace_system_run_live_stream_and_inline_ask_card_work_end_to_end(cx: &mut TestAppContext) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let host_agent_id = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_00a1);
    let target = TargetRef::new(format!("agent:{host_agent_id}"));
    let task_id = app_chat_task_id(node_id, target.as_str());
    let ask_id = Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0055);

    updates.send(Update::Linked(true)).expect("linked");
    updates
        .send(Update::Agents(vec![TargetSummary {
            node_id,
            target: target.clone(),
            name: "Renoa".to_owned(),
            purpose: None,
            primary: true,
        }]))
        .expect("agents");
    cx.run_until_parked();

    // Serve Home's feed with an open `ask_owner` question carrying clickable choices for Renoa.
    let feed_json = serde_json::json!({
        "today": "Quiet morning.",
        "unread": 1,
        "seen_through": 1,
        "items": [{
            "id": ask_id.to_string(),
            "sequence": 1,
            "kind": "ask",
            "agent": { "id": host_agent_id.to_string(), "name": "Renoa" },
            "title": "Renoa asks",
            "body": "Should I place the Groww rebalance order now?",
            "at_ms": 1_700_000_000_000_i64,
            "done": false,
            "action": "answer",
            "subject_id": task_id.as_uuid().to_string(),
            "urgency": "normal",
            "choices": ["Yes, proceed", "Discuss first"]
        }]
    })
    .to_string();
    loop {
        cx.run_until_parked();
        let mut served = false;
        while let Ok(command) = asked.try_recv() {
            if let Command::Host(call) = command {
                served = true;
                let reply = if call.path.starts_with("/v1/host/feed") {
                    feed_json.clone()
                } else {
                    r#"{"automations":[]}"#.to_owned()
                };
                let _ = call.answered.send(crate::link::host::Answer::Said(reply));
            }
        }
        if !served {
            break;
        }
    }

    // Scheduled automation trigger + tool call + live TextDelta stream.
    let cmd = CommandId::new();
    let exec_id = ExecutionId::new();
    let exec = |seq: u64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: exec_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * 1_000,
                kind,
            },
        },
    };
    updates
        .send(Update::Events(vec![
            TaskEvent {
                event_id: TaskEventId::new(),
                task_id,
                sequence: 0,
                kind: TaskEventKind::CommandSubmitted {
                    command: renoa_protocol::CommandEnvelope {
                        command_id: cmd,
                        principal_id: renoa_protocol::PrincipalId::new(),
                        surface: renoa_protocol::SurfaceRef::new("automations"),
                        target,
                        input: CommandInput::from_text(
                            "(Scheduled run \"Portfolio check\", due 9:00 AM.)\n\nCheck Groww.",
                        ),
                        origin: None,
                    },
                },
            },
            exec(1, ExecutionEventKind::TurnStarted),
            exec(
                2,
                ExecutionEventKind::ToolStarted {
                    call_id: "t1".to_owned(),
                    name: "mcp__groww__holdings".to_owned(),
                    arguments: serde_json::json!({ "account": "primary" }),
                    activity: Some("Checking Groww holdings".to_owned()),
                },
            ),
        ]))
        .expect("send running turn");
    cx.run_until_parked();

    // Before streaming tokens arrive: SystemRun chip + Liquid-Glass Shimmer live pill + inline Ask card mount.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("system-run", 0usize)).is_some());
        assert!(window.try_find(("system-run-body", 0usize)).is_none());
        assert!(window.try_find("live-trace").is_some());
        assert!(window.try_find("chat-ask-card").is_some());
        // Click the scheduled chip to expand its prompt detail.
        window.click(("system-run", 0usize), cx);
        window.render_frame(cx);
        assert!(window.try_find(("system-run-body", 0usize)).is_some());
        // Click the first inline decision chip to answer the ask right inside chat.
        window.click("chat-ask-choice-0", cx);
    })
    .expect("render live turn and click ask chip");
    cx.run_until_parked();

    updates
        .send(Update::Live {
            task_id,
            command_id: cmd,
            activity: renoa_protocol::LiveActivity::TextDelta {
                sequence: 0,
                text: "Portfolio looks ".to_owned(),
            },
        })
        .expect("send live delta");
    cx.run_until_parked();

    // Answering the inline chip sends the chosen text to the open chat and hides the card.
    let mut answered_text = None;
    while let Ok(command) = chat_command(&mut asked) {
        if let Command::Send {
            task_id: sent_to,
            text,
            sent,
            ..
        } = command
        {
            assert_eq!(sent_to, task_id);
            answered_text = Some(text);
            if let Some(tx) = sent {
                let _ = tx.send(true);
            }
        }
    }
    assert_eq!(answered_text.as_deref(), Some("Yes, proceed"));

    // Finish tool & turn; work-trace pill mounts above the reply and toggles on click.
    updates
        .send(Update::Events(vec![
            exec(
                3,
                ExecutionEventKind::ToolFinished {
                    call_id: "t1".to_owned(),
                    output: "All green".to_owned(),
                    is_error: false,
                },
            ),
            exec(
                4,
                ExecutionEventKind::AssistantMessage {
                    text: "Portfolio looks balanced.".to_owned(),
                    note: false,
                },
            ),
            exec(
                5,
                ExecutionEventKind::ExecutionTerminated {
                    terminal: ExecutionTerminal::Completed,
                },
            ),
        ]))
        .expect("finish turn");
    cx.run_until_parked();

    // Visual provenance thread mounts non-expanding above the final reply alongside the Copy footer.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("chat-ask-card").is_none());
        assert!(window.try_find(("work-trace", 1usize)).is_some());
        assert!(window.try_find(("copy-reply", 1usize)).is_some());
    })
    .expect("render finished turn with visual provenance thread");
    let _ = chats;
}

#[gpui_kit::test]
fn progress_note_renders_plainly_and_disappears_on_final(cx: &mut TestAppContext) {
    let (window, chats, _asked, updates) = open(cx);
    let node_id = NodeId::new();
    let renoa = agent(node_id, "Renoa");
    let target = renoa.target.clone();
    let task_id = app_chat_task_id(node_id, target.as_str());

    updates.send(Update::Linked(true)).unwrap();
    updates.send(Update::Agents(vec![renoa])).unwrap();
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        chats.update(cx, |chats, cx| chats.open_agent(0, window, cx));
    })
    .unwrap();
    cx.run_until_parked();

    let cmd = CommandId::new();
    let exec_id = ExecutionId::new();
    let exec = |seq: u64, kind: ExecutionEventKind| TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: exec_id,
                sequence: seq,
                recorded_at_ms: i64::try_from(seq).expect("seq") * 1_000,
                kind,
            },
        },
    };

    // Owner sends a prompt; Renoa writes a progress note then runs a tool.
    updates
        .send(Update::Events(vec![
            TaskEvent {
                event_id: TaskEventId::new(),
                task_id,
                sequence: 0,
                kind: TaskEventKind::CommandSubmitted {
                    command: renoa_protocol::CommandEnvelope {
                        command_id: cmd,
                        principal_id: renoa_protocol::PrincipalId::new(),
                        surface: renoa_protocol::SurfaceRef::new("mac"),
                        target,
                        input: CommandInput::from_text("Check my NIFTY levels"),
                        origin: None,
                    },
                },
            },
            exec(1, ExecutionEventKind::TurnStarted),
            exec(
                2,
                ExecutionEventKind::AssistantMessage {
                    text: "Pulling live **NIFTY** quotes now.".to_owned(),
                    note: true,
                },
            ),
            exec(
                3,
                ExecutionEventKind::ToolStarted {
                    call_id: "q1".to_owned(),
                    name: "upstox.market_quote".to_owned(),
                    arguments: serde_json::json!({}),
                    activity: Some("Fetching Upstox quotes".to_owned()),
                },
            ),
        ]))
        .unwrap();
    cx.run_until_parked();

    // While working, the progress note renders plainly above live-trace, not as a reply bubble.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("live-note", 1usize)).is_some());
        assert!(window.try_find(("note", 1usize)).is_some());
        assert!(window.try_find(("agent-line", 1usize)).is_none());
        assert!(window.try_find("live-trace").is_some());
    })
    .unwrap();

    // As soon as the final reply streams in, the progress note disappears cleanly.
    updates
        .send(Update::Live {
            task_id,
            command_id: cmd,
            activity: renoa_protocol::LiveActivity::TextDelta {
                sequence: 0,
                text: "NIFTY is trading at 24,850.".to_owned(),
            },
        })
        .unwrap();
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("live-note", 1usize)).is_none());
        assert!(window.try_find(("agent-line", 1usize)).is_some());
    })
    .unwrap();

    // Final message commits; intermediate reply stays gone and provenance + final reply remain.
    updates
        .send(Update::Events(vec![
            exec(
                4,
                ExecutionEventKind::ToolFinished {
                    call_id: "q1".to_owned(),
                    output: "24850".to_owned(),
                    is_error: false,
                },
            ),
            exec(
                5,
                ExecutionEventKind::AssistantMessage {
                    text: "NIFTY is trading at 24,850 (+0.6%).".to_owned(),
                    note: false,
                },
            ),
            exec(
                6,
                ExecutionEventKind::ExecutionTerminated {
                    terminal: ExecutionTerminal::Completed,
                },
            ),
        ]))
        .unwrap();
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("live-note", 1usize)).is_none());
        assert!(window.try_find(("work-trace", 1usize)).is_some());
        assert!(window.try_find(("agent-line", 1usize)).is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn home_command_center_quick_ask_and_sidebar_status_indicators(cx: &mut TestAppContext) {
    use crate::link::host::Answer;

    let (window, chats, mut asked, updates) = open(cx);
    chats.update(cx, |chats, _| chats.on_home = true);
    let node_id = NodeId::new();
    let main_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let mut main_agent = agent(node_id, "Renoa");
    main_agent.target = TargetRef::new(format!("agent:{main_id}"));
    let mut second_agent = agent(node_id, "Researcher");
    second_agent.target = TargetRef::new(format!("agent:{second_id}"));
    let main_task = app_chat_task_id(node_id, main_agent.target.as_str());
    let second_task = app_chat_task_id(node_id, second_agent.target.as_str());

    updates
        .send(Update::Agents(vec![
            second_agent.clone(),
            main_agent.clone(),
        ]))
        .expect("send agents");
    updates
        .send(Update::Main(Some(main_id)))
        .expect("pin main agent");
    updates.send(Update::Linked(true)).expect("link");
    cx.run_until_parked();

    let feed_json = serde_json::json!({
        "today": "Markets steady; 1 decision waiting.",
        "unread": 1,
        "seen_through": 0,
        "items": [{
            "id": Uuid::new_v4(),
            "sequence": 1,
            "kind": "ask",
            "agent": {"id": main_id, "name": "Renoa"},
            "title": "Renoa",
            "body": "Review morning digest?",
            "at_ms": 1_700_000_000_000_i64,
            "done": false,
            "action": "answer",
            "subject_id": main_task.as_uuid().to_string(),
            "urgency": "normal",
            "choices": ["Yes", "Later"]
        }],
        "next_before": null
    })
    .to_string();
    let apps_path = format!("/v1/host/agents/{main_id}/apps");
    let apps_json = serde_json::json!({
        "apps": [
            {"connection": "groww-mcp", "name": "Groww", "on": true},
            {"connection": "browse", "name": null, "on": true},
            {"connection": "paused-app", "name": "Paused", "on": false}
        ]
    })
    .to_string();

    let serve_host = |asked: &mut mpsc::UnboundedReceiver<Command>| {
        while let Ok(command) = asked.try_recv() {
            if let Command::Host(call) = command {
                let body = match call.path.as_str() {
                    "/v1/host/feed" => feed_json.clone(),
                    "/v1/host" => r#"{"automations":[]}"#.to_owned(),
                    p if p == apps_path => apps_json.clone(),
                    _ => "{}".to_owned(),
                };
                let _ = call.answered.send(Answer::Said(body));
            }
        }
    };

    serve_host(&mut asked);
    cx.run_until_parked();
    serve_host(&mut asked);
    cx.run_until_parked();

    // Command-Center Home shows agent cards, connected apps strip, Quick-Ask bar,
    // and slim sidebar shows the waiting-ask dot only on the agent with an open ask.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("home-agent", 0usize)).is_some());
        assert!(window.try_find(("home-agent", 1usize)).is_some());
        assert!(window.try_find("home-apps").is_some());
        assert!(window.try_find("home-composer").is_some());
        assert!(window.try_find("home-send").is_some());
        assert!(window.try_find(("agent-ask-dot", 0usize)).is_some());
        assert!(window.try_find(("agent-ask-dot", 1usize)).is_none());

        // Clicking the second agent card opens its conversation.
        window.click(("home-agent", 1usize), cx);
        window.render_frame(cx);
    })
    .expect("click Home agent card");
    cx.run_until_parked();

    chats.read_with(cx, |chats, _| {
        assert!(!chats.on_home, "clicking Home agent card leaves Home");
        assert_eq!(chats.chosen_task(), Some(second_task));
    });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        // Return to Home and send a Quick-Ask directly to the pinned main agent.
        window.click("home-row", cx);
        window.render_frame(cx);
    })
    .expect("return to Home");
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(chats.read(cx).on_home);
        chats.update(cx, |chats, cx| {
            chats.home_composer.update(cx, |composer, cx| {
                composer.set_value("Check today's portfolio", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("home-send", cx);
        window.render_frame(cx);
        assert!(!chats.read(cx).on_home);
        assert_eq!(chats.read(cx).chosen_task(), Some(main_task));
        assert!(chats.read(cx).home_composer.read(cx).value().is_empty());
    })
    .expect("send Quick-Ask from Home");
    cx.run_until_parked();

    let mut quick_sent = None;
    while let Ok(command) = asked.try_recv() {
        if let Command::Send {
            task_id,
            text,
            steer: true,
            ..
        } = command
        {
            quick_sent = Some((task_id, text));
        }
    }
    assert_eq!(
        quick_sent,
        Some((main_task, "Check today's portfolio".to_owned()))
    );
}

#[gpui_kit::test]
fn library_sidebar_board_blocks_inline_chat_card_live_sync_and_ask_bar(cx: &mut TestAppContext) {
    let main_id = Uuid::from_u128(0xbb);
    let node_id = NodeId::from_uuid(Uuid::from_u128(0x11));
    let main_agent = TargetSummary {
        node_id,
        target: TargetRef::new(format!("agent:{main_id}")),
        name: "Renoa".to_owned(),
        purpose: None,
        primary: true,
    };
    let main_task = app_chat_task_id(main_agent.node_id, main_agent.target.as_str());

    let (window, chats, mut asked, updates) = open(cx);
    updates.send(Update::Linked(true)).expect("chats listen");
    updates
        .send(Update::Agents(vec![main_agent]))
        .expect("chats listen");
    updates
        .send(Update::Main(Some(main_id)))
        .expect("chats listen");
    cx.run_until_parked();

    let list_json = serde_json::json!({
        "items": [{
            "slug": "shopping-cart",
            "title": "Shopping Cart",
            "subtitle": "Weekly groceries",
            "kind": "living",
            "pinned": true,
            "archived": false,
            "revision": "b1:1",
            "agent_id": main_id.to_string(),
            "updated_by": "agent",
            "block_count": 6,
            "created_at_ms": 1_700_000_000_000_i64,
            "updated_at_ms": 1_700_000_100_000_i64
        }],
        "next_cursor": null
    })
    .to_string();
    let board_json = serde_json::json!({
        "slug": "shopping-cart",
        "title": "Shopping Cart",
        "subtitle": "Weekly groceries",
        "kind": "living",
        "pinned": true,
        "archived": false,
        "revision": "b1:1",
        "agent_id": main_id.to_string(),
        "updated_by": "agent",
        "blocks": [
            {
                "type": "checklist",
                "id": "groceries",
                "title": "Groceries",
                "currency": "INR",
                "items": [
                    { "id": "milk", "label": "Milk", "meta": "2L", "amount": 120.0, "checked": false }
                ]
            },
            {
                "type": "entries",
                "id": "notes",
                "title": "Store Notes",
                "items": [{
                    "id": "e1",
                    "title": "Organic Dairy",
                    "subtitle": "Corner shop",
                    "status": "success",
                    "status_label": "In Stock",
                    "fields": [{ "label": "Aisle", "value": "3" }],
                    "body": "Fresh stock on mornings.",
                    "date": "Today"
                }]
            },
            {
                "type": "metrics",
                "id": "budget",
                "title": "Weekly Spend",
                "items": [{ "label": "Estimate", "value": "₹120", "note": "1 item", "status": "info" }]
            },
            {
                "type": "table",
                "id": "stores",
                "title": "Comparison",
                "columns": ["Store", "Total"],
                "rows": [["Local", "₹120"]]
            },
            {
                "type": "chart",
                "id": "trend",
                "title": "Spend Trend",
                "chart_type": "area",
                "x": ["W1", "W2"],
                "series": [{ "name": "Groceries", "values": [400.0, 450.0] }]
            },
            {
                "type": "markdown",
                "id": "summary",
                "title": "Notes",
                "body": "Remember reusable bags."
            }
        ],
        "created_at_ms": 1_700_000_000_000_i64,
        "updated_at_ms": 1_700_000_100_000_i64
    })
    .to_string();

    let serve_host = |asked: &mut mpsc::UnboundedReceiver<Command>, seen: &mut Vec<String>| {
        let mut sent = Vec::new();
        while let Ok(command) = asked.try_recv() {
            match command {
                Command::Host(call) => {
                    seen.push(call.path.clone());
                    let body = match call.path.as_str() {
                        "/v1/host/library" => list_json.clone(),
                        "/v1/host/library/shopping-cart" => board_json.clone(),
                        "/v1/host/feed" => {
                            r#"{"today":"Quiet","unread":0,"seen_through":0,"items":[],"next_before":null}"#
                                .to_owned()
                        }
                        "/v1/host" => r#"{"automations":[]}"#.to_owned(),
                        _ => "{}".to_owned(),
                    };
                    let _ = call.answered.send(crate::link::host::Answer::Said(body));
                }
                Command::Send {
                    task_id,
                    text,
                    context,
                    ..
                } => sent.push((task_id, text, context)),
                _ => {}
            }
        }
        sent
    };

    let mut seen_paths = Vec::new();
    serve_host(&mut asked, &mut seen_paths);
    cx.run_until_parked();
    serve_host(&mut asked, &mut seen_paths);
    cx.run_until_parked();

    // 1. Click Library in the sidebar and render all 6 block types + Ask bar.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("library-row").is_some());
        window.click("library-row", cx);
        window.render_frame(cx);
    })
    .expect("open Library from sidebar");
    cx.run_until_parked();
    serve_host(&mut asked, &mut seen_paths);
    cx.run_until_parked();
    serve_host(&mut asked, &mut seen_paths);
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(chats.read(cx).on_library);
        assert!(window.try_find("library-view").is_some());
        assert!(window.try_find("lib-pin-btn").is_some());
        assert!(window.try_find("library-composer").is_some());

        // 2. Ask Renoa from the docked board bar sends board context & opens chat.
        chats.update(cx, |chats, cx| {
            chats.library_composer.update(cx, |composer, cx| {
                composer.set_value("Add eggs", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("library-send", cx);
        window.render_frame(cx);
        assert!(!chats.read(cx).on_library);
        assert_eq!(chats.read(cx).chosen_task(), Some(main_task));
    })
    .expect("render Library and send Ask bar");
    cx.run_until_parked();
    let sent = serve_host(&mut asked, &mut seen_paths);
    assert_eq!(
        sent,
        vec![(
            main_task,
            "Add eggs".to_owned(),
            Some("Sent from Library board \"Shopping Cart\" (slug: shopping-cart).".to_owned()),
        )]
    );

    // 3. Deliver a live `library` tool completion + reply -> triggers live Library refresh
    // and renders a clickable inline chat card that opens the board in Library.
    seen_paths.clear();
    let cmd = CommandId::new();
    let now = crate::notice::now_ms();
    let exec = |seq, kind| TaskEvent {
        event_id: renoa_rcp_wire::TaskEventId::new(),
        task_id: main_task,
        sequence: seq,
        kind: TaskEventKind::ExecutionEvent {
            command_id: cmd,
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence: seq,
                recorded_at_ms: now,
                kind,
            },
        },
    };
    let append_out = r#"{"action":"append","slug":"shopping-cart","title":"Shopping Cart","kind":"living","revision":"b1:2","block_count":6,"updated_by":"agent","block_id":"groceries","item_label":"Eggs"}"#;
    updates
        .send(Update::Events(vec![
            exec(
                1,
                ExecutionEventKind::ToolStarted {
                    call_id: "c-lib".to_owned(),
                    name: "library".to_owned(),
                    arguments: serde_json::json!({}),
                    activity: None,
                },
            ),
            exec(
                2,
                ExecutionEventKind::ToolFinished {
                    call_id: "c-lib".to_owned(),
                    output: append_out.to_owned(),
                    is_error: false,
                },
            ),
            exec(
                3,
                ExecutionEventKind::AssistantMessage {
                    text: "Added Eggs to [Shopping Cart](renoa-library:shopping-cart).".to_owned(),
                    note: false,
                },
            ),
        ]))
        .expect("chats listen");
    cx.run_until_parked();
    serve_host(&mut asked, &mut seen_paths);
    cx.run_until_parked();

    assert!(
        seen_paths.iter().any(|p| p == "/v1/host/library"),
        "live library tool finish refreshes board list: {seen_paths:?}"
    );
    assert!(
        seen_paths
            .iter()
            .any(|p| p == "/v1/host/library/shopping-cart"),
        "live library tool finish refreshes open board: {seen_paths:?}"
    );

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("library-card", 0usize)).is_some(),
            "inline Library chat card renders under reply"
        );
        window.click(("library-card", 0usize), cx);
        window.render_frame(cx);
        assert!(
            chats.read(cx).on_library,
            "clicking inline chat card opens Library view"
        );
    })
    .expect("click inline Library chat card");
}

#[gpui_kit::test]
fn chat_attachments_menu_paste_upload_failure_restore_and_transcript_render(
    cx: &mut TestAppContext,
) {
    let (window, chats, mut asked, updates) = open(cx);
    let node_id = NodeId::new();
    let task_id = app_chat_task_id(node_id, "renoa");
    updates.send(Update::Linked(true)).expect("linked");
    updates
        .send(Update::Agents(vec![agent(node_id, "Renoa")]))
        .expect("agents");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("agent", 0usize), cx);
        window.render_frame(cx);
    })
    .expect("open chat");
    cx.run_until_parked();
    while chat_command(&mut asked).is_ok() {}

    // 1. Clicking '+' opens the Files/Folder menu; Esc closes it.
    cx.update_window(window, |_, window, cx| {
        window.click("attach-btn", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("attach-files").is_some(),
            "attach popover must show Attach files"
        );
        assert!(
            window.try_find("attach-folder").is_some(),
            "attach popover must show Attach folder"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("attach-files").is_none(),
            "Esc must close the attach popover"
        );
    })
    .expect("toggle attach popover");

    // 2. Pasting a PNG screenshot stages it in the composer, and removing clears it.
    let png = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE,
    ];
    let paste_item = gpui_kit::ClipboardItem {
        entries: vec![gpui_kit::ClipboardEntry::Image(
            gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.clone()),
        )],
    };
    cx.update_window(window, |_, window, cx| {
        let consumed = chats.update(cx, |chats, cx| {
            chats.handle_composer_paste(&paste_item, window, cx)
        });
        assert!(
            consumed,
            "pasting an image must be intercepted as an attachment"
        );
        window.render_frame(cx);
        assert!(
            window.try_find("staged-attachments").is_some(),
            "staged attachment tray must render in composer"
        );
        window.click(("remove-attachment", 0usize), cx);
        window.render_frame(cx);
        assert!(
            window.try_find("staged-attachments").is_none(),
            "removing the only attachment must hide the tray"
        );
    })
    .expect("paste and remove attachment");

    // 3. Failed upload restores BOTH text and staged attachment with the exact same upload_id.
    let upload_id = cx
        .update_window(window, |_, window, cx| {
            chats.update(cx, |chats, cx| {
                assert!(chats.handle_composer_paste(&paste_item, window, cx));
                chats.composer.update(cx, |composer, cx| {
                    composer.set_value("Look at this", window, cx);
                });
                chats.attachments.staged(task_id)[0].upload_id
            })
        })
        .expect("stage for failed upload");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("send", cx);
    })
    .expect("click send to trigger upload");
    cx.run_until_parked();

    let mut failed_once = false;
    while let Ok(command) = asked.try_recv() {
        if let Command::Host(call) = command
            && call.path == format!("/v1/host/uploads/{upload_id}")
        {
            let _ = call.answered.send(crate::link::host::Answer::Lost);
            failed_once = true;
            break;
        }
    }
    assert!(failed_once, "send must start PUT /v1/host/uploads/{{id}}");
    cx.run_until_parked();
    chats.read_with(cx, |chats, cx| {
        assert_eq!(chats.composer.read(cx).value().as_ref(), "Look at this");
        let restored = chats.attachments.staged(task_id);
        assert_eq!(restored.len(), 1);
        assert_eq!(
            restored[0].upload_id, upload_id,
            "failed upload must preserve upload_id for idempotent resume"
        );
        assert!(chats.attachments.notice(task_id).is_some());
    });

    // 4. Retrying completes the upload, sends Command::Send with Attachment, and renders it in transcript.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("send", cx);
    })
    .expect("retry send");
    cx.run_until_parked();

    let len = png.len();
    let mut saw_start = false;
    let mut saw_part = false;
    let mut sent_attachment = None;
    for _ in 0..8 {
        while let Ok(command) = asked.try_recv() {
            match command {
                Command::Host(call) if call.path == format!("/v1/host/uploads/{upload_id}") => {
                    saw_start = true;
                    let _ = call.answered.send(crate::link::host::Answer::Said(
                        serde_json::json!({ "size": len, "received": 0, "complete": false })
                            .to_string(),
                    ));
                }
                Command::Host(call)
                    if call.path == format!("/v1/host/uploads/{upload_id}/parts/0") =>
                {
                    saw_part = true;
                    let _ = call.answered.send(crate::link::host::Answer::Said(
                        serde_json::json!({ "size": len, "received": len, "complete": true })
                            .to_string(),
                    ));
                }
                Command::Send {
                    task_id: sent_task,
                    text,
                    attachments,
                    sent: Some(ack),
                    ..
                } => {
                    assert_eq!(sent_task, task_id);
                    assert_eq!(text, "Look at this");
                    assert_eq!(attachments.len(), 1);
                    assert_eq!(attachments[0].upload_id(), upload_id);
                    assert_eq!(attachments[0].name(), "pasted-image.png");
                    sent_attachment = Some(attachments[0].clone());
                    let _ = ack.send(true);
                }
                _ => {}
            }
        }
        cx.run_until_parked();
        if sent_attachment.is_some() {
            break;
        }
    }
    assert!(
        saw_start && saw_part,
        "retry must finish start + part 0 upload"
    );
    let sent_attachment = sent_attachment.expect("Command::Send must carry uploaded Attachment");

    // Feed the admitted command event back and verify owner-attachments renders cleanly.
    updates
        .send(Update::Events(vec![crate::test_events::said(
            task_id,
            1,
            CommandInput::Text {
                text: "Look at this".to_owned(),
                context: None,
                author: renoa_protocol::Author::Principal,
                quiet: false,
                steer: true,
                attachments: vec![sent_attachment],
            },
        )]))
        .expect("emit admitted attachment command");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("owner-attachments", 0usize)).is_some(),
            "sent attachment must render on the owner row in the transcript"
        );
    })
    .expect("render sent attachment in transcript");
}
