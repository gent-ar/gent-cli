use gent_protocol::{
    GOAL_CAPABILITY, GoalFrame, GoalRejectionCode, read_json_frame, write_json_frame,
};
use gent_types::{CapabilitySet, GoalReportOutcome, GoalStatus};
use serde_json::{Value, json};
use tokio::net::UnixListener;

use crate::goal_cli::tests::{goal, negotiate};

#[derive(Clone)]
enum Answer {
    Current(Option<gent_types::GoalRecord>),
    Echo,
    Refuse(GoalRejectionCode),
}

fn serve(listener: UnixListener, answers: Vec<Answer>) -> tokio::task::JoinHandle<Vec<GoalFrame>> {
    tokio::spawn(async move {
        let mut seen = Vec::new();
        for answer in answers {
            let mut stream =
                negotiate(&listener, CapabilitySet(vec![GOAL_CAPABILITY.into()])).await;
            let request: GoalFrame = read_json_frame(&mut stream).await.unwrap();
            let request_id = request.request_id().to_owned();
            let reply = match (answer, &request) {
                (Answer::Refuse(code), _) => GoalFrame::Rejected { request_id, code },
                (
                    Answer::Current(goal),
                    GoalFrame::Read {
                        conversation_id, ..
                    },
                ) => GoalFrame::Goal {
                    request_id,
                    conversation_id: conversation_id.clone(),
                    goal,
                },
                (
                    Answer::Echo,
                    GoalFrame::Set {
                        conversation_id,
                        objective,
                        ..
                    },
                ) => {
                    let mut set = goal(1, GoalStatus::Active);
                    set.binding.goal_id = "goal-2".into();
                    set.objective.clone_from(objective);
                    GoalFrame::Goal {
                        request_id,
                        conversation_id: conversation_id.clone(),
                        goal: Some(set),
                    }
                }
                (Answer::Echo, GoalFrame::Report { goal_id, .. }) => {
                    let mut done = goal(5, GoalStatus::Complete);
                    done.active_since = None;
                    done.binding.goal_id.clone_from(goal_id);
                    GoalFrame::Goal {
                        request_id,
                        conversation_id: done.binding.conversation_id.clone(),
                        goal: Some(done),
                    }
                }
                (_, other) => panic!("unexpected goal request {other:?}"),
            };
            write_json_frame(&mut stream, &reply).await.unwrap();
            seen.push(request);
        }
        seen
    })
}

async fn call(
    directory: &tempfile::TempDir,
    conversation: Option<&str>,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    super::call(
        Some(directory.path().into()),
        true,
        conversation,
        name,
        &args,
    )
    .await
    .map_err(|error| error.to_string())
}

fn code(error: &str) -> String {
    serde_json::from_str::<Value>(error).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn listener(directory: &tempfile::TempDir) -> UnixListener {
    UnixListener::bind(directory.path().join("gentd.sock")).unwrap()
}

#[tokio::test]
async fn goal_m1_get_reads_only_the_bound_conversation() {
    let directory = tempfile::tempdir().unwrap();
    let server = serve(
        listener(&directory),
        vec![Answer::Current(Some(goal(4, GoalStatus::Active)))],
    );
    let reply = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_get",
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(reply["goal"]["binding"]["goalId"], "goal-1");
    let seen = server.await.unwrap();
    assert!(
        matches!(&seen[..], [GoalFrame::Read { conversation_id, .. }] if conversation_id.0 == "conversation-1")
    );
}

#[tokio::test]
async fn goal_m2_set_refuses_to_replace_an_unfinished_goal_unless_asked() {
    let directory = tempfile::tempdir().unwrap();
    let active = Answer::Current(Some(goal(4, GoalStatus::Active)));
    let mut paused = goal(5, GoalStatus::Paused);
    paused.active_since = None;
    let server = serve(
        listener(&directory),
        vec![
            active.clone(),
            Answer::Current(Some(paused)),
            active,
            Answer::Echo,
        ],
    );
    for _ in 0..2 {
        let error = call(
            &directory,
            Some("conversation-1"),
            "gent_goal_set",
            json!({"objective": "Other"}),
        )
        .await
        .unwrap_err();
        assert_eq!(code(&error), "goalAlreadySet");
    }
    let reply = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_set",
        json!({"objective": "Other", "replace": true, "tokenBudget": 900}),
    )
    .await
    .unwrap();
    assert_eq!(reply["goal"]["objective"], "Other");
    let seen = server.await.unwrap();
    assert!(matches!(
        &seen[3],
        GoalFrame::Set { conversation_id, token_budget: Some(900), .. } if conversation_id.0 == "conversation-1"
    ));
}

#[tokio::test]
async fn goal_m3_update_reports_on_the_bound_goal_and_refuses_another_goal() {
    let directory = tempfile::tempdir().unwrap();
    let active = Answer::Current(Some(goal(4, GoalStatus::Active)));
    let server = serve(
        listener(&directory),
        vec![active.clone(), active, Answer::Echo],
    );
    let error = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_update",
        json!({"status": "complete", "goalId": "goal-of-another-conversation"}),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), "goalMissing");
    let reply = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_update",
        json!({"status": "complete", "note": "Done"}),
    )
    .await
    .unwrap();
    assert_eq!(reply["goal"]["status"], "complete");
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 3);
    assert!(matches!(
        &seen[2],
        GoalFrame::Report { goal_id, outcome: GoalReportOutcome::Complete, note: Some(note), .. }
            if goal_id == "goal-1" && note == "Done"
    ));
}

#[tokio::test]
async fn goal_m4_refusals_are_typed_codes_and_an_unbound_server_touches_no_goal() {
    let directory = tempfile::tempdir().unwrap();
    let server = serve(
        listener(&directory),
        vec![
            Answer::Current(Some(goal(4, GoalStatus::Active))),
            Answer::Refuse(GoalRejectionCode::GoalNoActiveTurn),
            Answer::Refuse(GoalRejectionCode::GoalRevisionMismatch),
            Answer::Refuse(GoalRejectionCode::GoalObserverDisabled),
        ],
    );
    let error = call(&directory, None, "gent_goal_get", json!({}))
        .await
        .unwrap_err();
    assert_eq!(code(&error), "goalConversationMissing");
    let error = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_update",
        json!({"status": "blocked"}),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), "goalNoActiveTurn");
    let error = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_get",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), "goalRevisionMismatch");
    let error = call(
        &directory,
        Some("conversation-1"),
        "gent_goal_get",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), "goalObserverDisabled");
    assert_eq!(server.await.unwrap().len(), 4);
}
