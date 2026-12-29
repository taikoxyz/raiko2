    #[tokio::test]
    async fn invalidated_publication_preserves_completed_roots_without_exact_commit() -> Result<()>
    {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let roots = [
            ("task_allocated", RunnerStatus::Allocated),
            ("task_running", RunnerStatus::Running),
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
            ("task_completed", RunnerStatus::Completed),
        ];
        for (root, status) in roots {
            add_root(&observer, &task_id, root, status).await?;
        }
        let owners =
            publication_owner_incarnations(&runtime, &RuntimeObserver::root_task_ref(&task_id))
                .await;
        observer
            .mark_proof_publication_failed(
                &task_id,
                "prove",
                "proof invalidated during completion",
                PublicationFailureDisposition::Invalidated,
                None,
                &owners,
            )
            .await;

        for root in ["task_allocated", "task_running"] {
            let invalidated = runtime.get_task(root).await?.expect("invalidated task");
            assert_eq!(invalidated.runner_status, RunnerStatus::Cancelled, "{root}");
            assert_eq!(invalidated.proof_uri, None, "{root}");
            assert_eq!(
                invalidated.error.as_deref(),
                Some("proof invalidated during completion"),
                "{root}"
            );
        }
        for (root, status) in [
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
            ("task_completed", RunnerStatus::Completed),
        ] {
            let terminal = runtime.get_task(root).await?.expect("terminal task");
            assert_eq!(terminal.runner_status, status, "{root}");
            assert_eq!(terminal.proof_uri, None, "{root}");
            assert_eq!(terminal.error, None, "{root}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn invalidated_publication_rolls_back_only_completed_root_with_exact_proof_uri()
    -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        for root_id in ["task_exact", "task_other"] {
            add_root(&observer, &task_id, root_id, RunnerStatus::Completed).await?;
        }
        for (root_id, proof_uri) in [
            ("task_exact", "memory://canonical-proof"),
            ("task_other", "memory://older-proof"),
        ] {
            let mut record = runtime.get_task(root_id).await?.expect("runtime root");
            record.proof_uri = Some(proof_uri.into());
            runtime.upsert_task(&record).await?;
        }
        let publication = PublishedProofCommit {
            proof_uri: "memory://canonical-proof".into(),
            synchronized_roots: std::collections::HashSet::from(["task_exact".into()]),
            root_ref: "proposal".into(),
            descriptor: ProofArtifactDescriptor {
                proof_uri: "memory://canonical-proof".into(),
                content_hash: "hash".into(),
                generation: Some(1),
            },
        };
        let owners =
            publication_owner_incarnations(&runtime, &RuntimeObserver::root_task_ref(&task_id))
                .await;

        observer
            .mark_proof_publication_failed(
                &task_id,
                "prove",
                "canonical proof invalidated",
                PublicationFailureDisposition::Invalidated,
                Some(&publication),
                &owners,
            )
            .await;

        let exact = runtime.get_task("task_exact").await?.expect("exact root");
        assert_eq!(exact.runner_status, RunnerStatus::Cancelled);
        assert_eq!(exact.proof_uri, None);
        let other = runtime.get_task("task_other").await?.expect("other root");
        assert_eq!(other.runner_status, RunnerStatus::Completed);
        assert_eq!(other.proof_uri.as_deref(), Some("memory://older-proof"));
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_preserves_artifact_referenced_by_completed_root() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let network_pair = observer.network_pair.as_str();
        let pipeline = PipelineKey::ShastaNative;
        let route = observer.route;
        for (root_id, status) in [
            ("task_running", RunnerStatus::Running),
            ("task_completed", RunnerStatus::Completed),
        ] {
            add_root(&observer, &task_id, root_id, status).await?;
        }
        let proof_ref = RuntimeObserver::root_task_ref(&task_id);
        let proof_bytes = serde_json::to_vec(&proof_fixture())?;
        let artifact = publish_proof(
            &runtime,
            network_pair,
            pipeline,
            route,
            &proof_ref,
            &proof_bytes,
        )
        .await?;
        runtime.upsert_proof_artifact(artifact.clone()).await?;
        let mut completed = runtime
            .get_task("task_completed")
            .await?
            .expect("completed root");
        completed.proof_uri = Some(artifact.proof_uri.clone());
        runtime.upsert_task(&completed).await?;
        let running = runtime
            .get_task("task_running")
            .await?
            .expect("running root");
        runtime
            .cancel_task_if_current(&running.lifetime(), None)
            .await?;

        assert!(
            runtime
                .get_proof_artifact(network_pair, pipeline, route, &proof_ref)
                .await?
                .is_some(),
            "shared active artifact must remain readable"
        );
        assert!(
            runtime
                .read_proof_artifact_bytes(network_pair, pipeline, route, &proof_ref)
                .await?
                .is_some()
        );
        assert_eq!(
            runtime
                .get_task("task_completed")
                .await?
                .expect("completed root")
                .runner_status,
            RunnerStatus::Completed
        );
        assert_eq!(
            runtime
                .get_task("task_running")
                .await?
                .expect("cancelled root")
                .runner_status,
            RunnerStatus::Cancelled
        );
        Ok(())
    }

    #[tokio::test]
    async fn retryable_publication_failure_resets_only_active_roots() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let roots = [
            ("task_allocated", RunnerStatus::Allocated),
            ("task_running", RunnerStatus::Running),
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
            ("task_completed", RunnerStatus::Completed),
        ];
        for (root_id, status) in roots {
            add_root(&observer, &task_id, root_id, status).await?;
        }
        let owners =
            publication_owner_incarnations(&runtime, &RuntimeObserver::root_task_ref(&task_id))
                .await;

        observer
            .mark_proof_publication_failed(
                &task_id,
                "prove",
                "transient artifact store failure",
                PublicationFailureDisposition::Retryable,
                None,
                &owners,
            )
            .await;

        for root in ["task_allocated", "task_running"] {
            let retryable = runtime.get_task(root).await?.expect("retryable task");
            assert_eq!(retryable.runner_status, RunnerStatus::Allocated, "{root}");
            assert_eq!(retryable.proof_uri, None, "{root}");
            assert_eq!(
                retryable.error.as_deref(),
                Some("transient artifact store failure"),
                "{root}"
            );
        }
        for (root, status) in [
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
            ("task_completed", RunnerStatus::Completed),
        ] {
            let terminal = runtime.get_task(root).await?.expect("terminal task");
            assert_eq!(terminal.runner_status, status, "{root}");
            assert_eq!(terminal.proof_uri, None, "{root}");
            assert_eq!(terminal.error, None, "{root}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn proof_publication_success_updates_active_and_completed_shared_roots() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;

        let roots = [
            ("task_allocated", RunnerStatus::Allocated),
            ("task_running", RunnerStatus::Running),
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
            ("task_completed", RunnerStatus::Allocated),
        ];
        for (root, status) in roots {
            add_root(&observer, &task_id, root, status).await?;
        }

        let proof_task = prove_task(&task_id);
        let execution_permit = engine_execution_permit(&observer, &task_id, &proof_task).await?;
        let completion_permit =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &execution_permit).await?;
        let mut concurrently_completed = runtime
            .get_task("task_completed")
            .await?
            .context("root to reconcile")?;
        concurrently_completed.runner_status = RunnerStatus::Completed;
        runtime.upsert_task(&concurrently_completed).await?;

        complete_proposal(
            &observer,
            &task_id,
            proof_fixture(),
            &completion_permit,
            &execution_permit,
        )
        .await?;

        for root in ["task_allocated", "task_running"] {
            let active = runtime.get_task(root).await?.expect("active task");
            assert_eq!(active.runner_status, RunnerStatus::Completed, "{root}");
            assert!(active.proof_uri.is_some(), "{root}");
        }
        for (root, status) in [
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
        ] {
            let terminal = runtime.get_task(root).await?.expect("terminal task");
            assert_eq!(terminal.runner_status, status, "{root}");
            assert_eq!(terminal.proof_uri, None, "{root}");
        }
        let completed = runtime
            .get_task("task_completed")
            .await?
            .expect("completed task");
        assert_eq!(completed.runner_status, RunnerStatus::Completed);
        assert!(completed.proof_uri.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn publication_sync_accepts_concurrently_reconciled_completed_root() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        add_root(&observer, &task_id, "root", RunnerStatus::Allocated).await?;
        let execution_permit =
            engine_execution_permit(&observer, &task_id, &prove_task(&task_id)).await?;
        let completion_permit =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &execution_permit).await?;
        let mut root = runtime.get_task("root").await?.context("active root")?;
        root.runner_status = RunnerStatus::Completed;
        runtime.upsert_task(&root).await?;

        complete_proposal(
            &observer,
            &task_id,
            proof_fixture(),
            &completion_permit,
            &execution_permit,
        )
        .await?;

        let root = runtime.get_task("root").await?.context("completed root")?;
        assert_eq!(root.runner_status, RunnerStatus::Completed);
        assert!(root.proof_uri.is_some());
        let proof_ref = RuntimeObserver::root_task_ref(&task_id);
        let (pipeline, route) = (PipelineKey::ShastaNative, observer.route);
        assert!(
            runtime
                .read_proof_artifact_bytes(&observer.network_pair, pipeline, route, &proof_ref)
                .await?
                .is_some()
        );
        assert!(
            runtime
                .get_pending_proof_publication(&observer.network_pair, pipeline, route, &proof_ref)
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn stale_completion_failure_cannot_cancel_replacement_incarnation() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let pipeline = PipelineKey::ShastaNative;
        let proof_ref = RuntimeObserver::root_task_ref(&task_id);
        let stale_owner = add_root(&observer, &task_id, "root", RunnerStatus::Running)
            .await?
            .incarnation_id;
        remove_task(&runtime, "root").await?;
        let replacement = add_root(&observer, &task_id, "root", RunnerStatus::Running).await?;
        assert_ne!(stale_owner, replacement.incarnation_id);
        assert!(
            runtime
                .checkpoint_pending_proof_publication(
                    "taiko_dev/ethereum",
                    pipeline,
                    pipeline.route(),
                    &proof_ref,
                    &[replacement.incarnation_id],
                    b"replacement-proof",
                )
                .await?
        );

        observer
            .mark_proof_publication_failed(
                &task_id,
                "prove",
                "stale worker invalidation",
                PublicationFailureDisposition::Invalidated,
                None,
                &[stale_owner],
            )
            .await;

        let replacement = runtime.get_task("root").await?.expect("replacement root");
        assert_eq!(replacement.runner_status, RunnerStatus::Running);
        assert_eq!(replacement.error, None);
        assert!(
            runtime
                .get_recoverable_pending_proof_publication(
                    "taiko_dev/ethereum",
                    pipeline,
                    pipeline.route(),
                    &proof_ref,
                )
                .await?
                .is_some()
        );
        Ok(())
    }
