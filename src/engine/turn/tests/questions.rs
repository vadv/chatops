use super::*;
#[tokio::test]
async fn a_question_answer_is_single_use_and_resumes_without_escalating_plan_mode() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::for_tests(dir.path()).await;
    let chat = app.store.create_chat("c", "default").await.unwrap();
    let h = app
        .create_thread(&chat.id, Some("VPN".into()))
        .await
        .unwrap();
    let pending = crate::store::PendingQuestion {
        id: "question-1".into(),
        question: "Start the VPN client?".into(),
        choices: vec![
            crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            },
            crate::store::QuestionChoice {
                id: "deny".into(),
                title: "Deny".into(),
            },
        ],
        expires: ids::system_time_rfc3339(std::time::SystemTime::now() + Duration::from_secs(3600)),
        action_token: "one-question-secret".into(),
    };
    h.set_pending_for_tests(Some(pending.clone()));
    assert!(
        h.meta_api()["waiting_for_user"]["action_token"].is_null(),
        "the push credential is not browser-readable thread metadata"
    );

    let error = app
        .clone()
        .answer_question(h.clone(), "question-1", "approve", Some("wrong"))
        .await
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::UNAUTHORIZED);
    assert!(h.queue().is_empty());

    // Two devices can race the same button. The gate admits one answer and the other sees the
    // resolved question; no duplicate user message and no duplicate turn can result.
    let first_app = app.clone();
    let second_app = app.clone();
    let (first, second) = futures::join!(
        first_app.answer_question(
            h.clone(),
            "question-1",
            "approve",
            Some("one-question-secret")
        ),
        second_app.answer_question(
            h.clone(),
            "question-1",
            "approve",
            Some("one-question-secret")
        )
    );
    assert_eq!(
        [first, second]
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
    assert_eq!(h.meta().waiting_for_user, None);
    assert!(
        h.blocks().iter().any(|b| {
            b.kind == Kind::User && b.text == "Answer to “Start the VPN client?”: Approve"
        }),
        "the model gets an explicit answer in the transcript"
    );
    let stored = app.store.read_chat_meta(&chat.id).await.unwrap();
    assert_eq!(
        stored.mode,
        crate::store::MODE_PLAN,
        "approval did not escalate tools"
    );

    h.set_pending_for_tests(Some(crate::store::PendingQuestion {
        id: "expired-question".into(),
        expires: "2000-01-01T00:00:00.000Z".into(),
        ..pending
    }));
    let error = app
        .answer_question(
            h.clone(),
            "expired-question",
            "approve",
            Some("one-question-secret"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::GONE);
    assert_eq!(h.meta().waiting_for_user, None);
    assert!(
        answered(&h, 1),
        "an expired answer did not start another turn"
    );
}

#[tokio::test]
async fn a_pending_question_survives_restart_without_leaking_through_bootstrap() {
    let dir = tempfile::tempdir().unwrap();
    let thread_id;
    {
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app
            .create_thread(&chat.id, Some("VPN".into()))
            .await
            .unwrap();
        thread_id = h.id.clone();
        h.set_pending_for_tests(Some(crate::store::PendingQuestion {
            id: "restart-question".into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: ids::system_time_rfc3339(
                std::time::SystemTime::now() + Duration::from_secs(3600),
            ),
            action_token: "restart-secret".into(),
        }));
        h.persist(&app.store).await;
    }

    let app = App::for_tests(dir.path()).await;
    assert!(
        app.peek(&thread_id).is_none(),
        "an idle waiting question is not resumed as a running turn"
    );
    let threads = app.all_thread_apis().await;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0]["waiting_for_user"]["id"], "restart-question");
    assert!(
        threads[0]["waiting_for_user"]["action_token"].is_null(),
        "the non-resident bootstrap path strips the token too"
    );

    let h = app.thread(&thread_id).await.unwrap();
    app.answer_question(
        h.clone(),
        "restart-question",
        "approve",
        Some("restart-secret"),
    )
    .await
    .unwrap();
    assert!(wait_until(Duration::from_secs(30), || answered(&h, 1)).await);
}

#[tokio::test]
async fn a_question_expires_without_a_click_and_the_timer_survives_restart() {
    fn pending(id: &str) -> crate::store::PendingQuestion {
        crate::store::PendingQuestion {
            id: id.into(),
            question: "Start VPN?".into(),
            choices: vec![crate::store::QuestionChoice {
                id: "approve".into(),
                title: "Approve".into(),
            }],
            expires: ids::system_time_rfc3339(
                std::time::SystemTime::now() + Duration::from_millis(100),
            ),
            action_token: "secret".into(),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let thread_id;
    {
        let app = App::for_tests(dir.path()).await;
        let chat = app.store.create_chat("c", "default").await.unwrap();
        let h = app
            .create_thread(&chat.id, Some("VPN".into()))
            .await
            .unwrap();
        thread_id = h.id.clone();
        let question = pending("short-lived");
        app.schedule_question_expiry(h.id.clone(), question.id.clone(), question.expires.clone());
        h.set_pending_for_tests(Some(question));
        h.persist(&app.store).await;
        assert!(
            wait_until(Duration::from_secs(5), || {
                h.meta().waiting_for_user.is_none()
            })
            .await
        );
        assert!(
            h.queue().is_empty(),
            "expiry is not an answer and starts no turn"
        );
    }

    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    h.set_pending_for_tests(Some(pending("expired-while-down")));
    h.persist(&app.store).await;
    drop(h);
    drop(app);

    // Startup sees the saved deadline and schedules it even though the thread was non-resident.
    let app = App::for_tests(dir.path()).await;
    let h = app.thread(&thread_id).await.unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            h.meta().waiting_for_user.is_none()
        })
        .await
    );
}
