    #[tokio::test]
    async fn stale_cancellation_cannot_cancel_replacement_incarnation() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let stale = add_root(&observer, &task_id, "root", RunnerStatus::Running).await?;
        remove_task(&runtime, "root").await?;
        let replacement = add_root(&observer, &task_id, "root", RunnerStatus::Running).await?;
        assert_ne!(stale.incarnation_id, replacement.incarnation_id);

        assert!(matches!(
            runtime
                .cancel_task_if_current(&stale.lifetime(), None)
                .await?,
            raiko2_runtime::RuntimeMutationOutcome::Stale
        ));

        let replacement = runtime
            .get_task("root")
            .await?
            .context("replacement root")?;
        assert_eq!(replacement.runner_status, RunnerStatus::Running);
        Ok(())
    }
    #[tokio::test]
    async fn proof_publication_without_active_roots_invalidates_artifact_and_outbox() -> Result<()>
    {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let network_pair = "taiko_dev/ethereum";
        let pipeline = PipelineKey::ShastaNative;
        let route = observer.route;
        let proof_ref = RuntimeObserver::root_task_ref(&task_id);
        for (root_id, status) in [
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
        ] {
            add_root(&observer, &task_id, root_id, status).await?;
        }
        let proof = proof_fixture();
        let proof_bytes = serde_json::to_vec(&proof)?;
        runtime
            .upsert_pending_proof_publication(
                network_pair,
                pipeline,
                route,
                &proof_ref,
                &proof_bytes,
            )
            .await?;
        runtime
            .publish_proof_artifact_bytes(network_pair, pipeline, route, &proof_ref, &proof_bytes)
            .await?;

        let error = prove_proposal(&observer, &task_id, proof)
            .await
            .expect_err("publication without an active root must be invalidated");

        assert!(matches!(error, EngineObserverError::ProofInvalidated(_)));
        for (root_id, status) in [
            ("task_cancelled", RunnerStatus::Cancelled),
            ("task_failed", RunnerStatus::Failed),
        ] {
            let terminal = runtime.get_task(root_id).await?.expect("terminal task");
            assert_eq!(terminal.runner_status, status, "{root_id}");
            assert_eq!(terminal.proof_uri, None, "{root_id}");
        }
        assert!(
            runtime
                .read_proof_artifact_bytes(network_pair, pipeline, route, &proof_ref)
                .await?
                .is_none()
        );
        assert!(
            runtime
                .get_proof_artifact(network_pair, pipeline, route, &proof_ref)
                .await?
                .is_none()
        );
        assert!(
            runtime
                .get_pending_proof_publication(network_pair, pipeline, route, &proof_ref)
                .await?
                .is_none()
        );
        assert!(load_proposal_proof(&observer, &task_id).await?.is_none());
        Ok(())
    }
    #[tokio::test]
    async fn stale_execution_permit_cannot_mutate_replacement_incarnation() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let stage_task = preflight_task(&task_id);
        add_root(&observer, &task_id, "root", RunnerStatus::Running).await?;
        let stale_permit = engine_execution_permit(&observer, &task_id, &stage_task).await?;

        remove_task(&runtime, "root").await?;
        let before = add_root(&observer, &task_id, "root", RunnerStatus::Running).await?;

        let Err(checkpoint_error) =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &stale_permit).await
        else {
            anyhow::bail!("stale proof checkpoint claimed the replacement");
        };
        assert!(matches!(
            checkpoint_error,
            EngineObserverError::RuntimeSync(_)
        ));

        EngineObserver::on_task_started(
            &observer,
            &task_id,
            &stage_task,
            "stale-worker",
            &stale_permit,
        )
        .await;
        let error = EngineObserver::on_task_succeeded(
            &observer,
            &task_id,
            &stage_task,
            &EngineTaskSuccess::GuestInput {
                stage: raiko2_pipeline::PipelineStage::Preflight,
            },
            None,
            &stale_permit,
        )
        .await
        .expect_err("stale completion must be rejected");
        assert!(matches!(error, EngineObserverError::RuntimeSync(_)));

        let after = runtime
            .get_task("root")
            .await?
            .context("replacement root")?;
        assert_eq!(after.incarnation_id, before.incarnation_id);
        assert_eq!(after.runner_status, before.runner_status);
        assert_eq!(after.error, before.error);
        assert_eq!(after.metadata, before.metadata);
        Ok(())
    }

    #[tokio::test]
    async fn proof_checkpoint_includes_root_joined_before_checkpoint() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let proof_task = prove_task(&task_id);
        add_root(&observer, &task_id, "root-a", RunnerStatus::Running).await?;
        let execution_permit = engine_execution_permit(&observer, &task_id, &proof_task).await?;

        add_root(&observer, &task_id, "root-b", RunnerStatus::Allocated).await?;
        let completion_permit =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &execution_permit).await?;
        complete_proposal(
            &observer,
            &task_id,
            proof_fixture(),
            &completion_permit,
            &execution_permit,
        )
        .await?;

        for root in ["root-a", "root-b"] {
            let record = runtime.get_task(root).await?.context("shared root")?;
            assert_eq!(record.runner_status, RunnerStatus::Completed, "{root}");
            assert!(record.proof_uri.is_some(), "{root}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn proof_completion_includes_distinct_root_joined_after_checkpoint() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let network_pair = "taiko_dev/ethereum";
        let pipeline = PipelineKey::ShastaNative;
        let proof_ref = RuntimeObserver::root_task_ref(&task_id);
        let proof_task = prove_task(&task_id);
        add_root(&observer, &task_id, "root-a", RunnerStatus::Running).await?;
        let execution_permit = engine_execution_permit(&observer, &task_id, &proof_task).await?;
        let completion_permit =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &execution_permit).await?;

        add_root(&observer, &task_id, "root-b", RunnerStatus::Allocated).await?;
        complete_proposal(
            &observer,
            &task_id,
            proof_fixture(),
            &completion_permit,
            &execution_permit,
        )
        .await?;

        let root_a = runtime.get_task("root-a").await?.context("root a")?;
        let root_b = runtime.get_task("root-b").await?.context("root b")?;
        assert_eq!(root_a.runner_status, RunnerStatus::Completed);
        assert_eq!(root_b.runner_status, RunnerStatus::Completed);
        assert_eq!(root_a.proof_uri, root_b.proof_uri);
        assert!(root_a.proof_uri.is_some());
        assert!(
            runtime
                .get_proof_artifact(network_pair, pipeline, pipeline.route(), &proof_ref)
                .await?
                .is_some()
        );
        Ok(())
    }

    #[tokio::test]
    async fn proof_completion_excludes_replacement_joined_after_checkpoint() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let proof_task = prove_task(&task_id);
        for root in ["root-a", "root-b"] {
            add_root(&observer, &task_id, root, RunnerStatus::Running).await?;
        }
        let execution_permit = engine_execution_permit(&observer, &task_id, &proof_task).await?;
        let completion_permit =
            checkpoint_proposal(&observer, &task_id, &proof_fixture(), &execution_permit).await?;

        let old_root = runtime.get_task("root-a").await?.context("old root a")?;
        remove_task(&runtime, "root-a").await?;
        let replacement = add_root(&observer, &task_id, "root-a", RunnerStatus::Running).await?;
        assert_ne!(replacement.incarnation_id, old_root.incarnation_id);

        complete_proposal(
            &observer,
            &task_id,
            proof_fixture(),
            &completion_permit,
            &execution_permit,
        )
        .await?;

        let replacement = runtime
            .get_task("root-a")
            .await?
            .context("replacement root a")?;
        assert_eq!(replacement.runner_status, RunnerStatus::Running);
        assert!(replacement.proof_uri.is_none());
        let surviving_owner = runtime.get_task("root-b").await?.context("root b")?;
        assert_eq!(surviving_owner.runner_status, RunnerStatus::Completed);
        assert!(surviving_owner.proof_uri.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn terminal_failure_includes_late_joining_shared_root() -> Result<()> {
        let (runtime, observer, task_id) = observed_proposal(PipelineKey::ShastaNative)?;
        let task = preflight_task(&task_id);
        add_root(&observer, &task_id, "root-a", RunnerStatus::Running).await?;
        let execution_permit = engine_execution_permit(&observer, &task_id, &task).await?;

        add_root(&observer, &task_id, "root-b", RunnerStatus::Allocated).await?;
        let terminal_permit = EngineObserver::acquire_terminal_failure_permit(
            &observer,
            &task_id,
            &task,
            &execution_permit,
        )
        .await?;
        let projection = EngineObserver::on_task_failed(
            &observer,
            &task_id,
            &task,
            &raiko2_engine::TaskFailure::Other("terminal failure".to_owned()),
            terminal_permit,
        )
        .await?;

        assert_eq!(projection.root_owners().len(), 2);
        for root in ["root-a", "root-b"] {
            let record = runtime.get_task(root).await?.context("shared root")?;
            assert_eq!(record.runner_status, RunnerStatus::Failed, "{root}");
            assert_eq!(record.error.as_deref(), Some("terminal failure"), "{root}");
            assert!(
                projection.root_owners().contains(&RootOwner::new(
                    record.task_id.clone(),
                    record.incarnation_id,
                )),
                "{root}"
            );
        }
        Ok(())
    }

    async fn publication_owner_incarnations(
        runtime: &RuntimeManager,
        proof_ref: &str,
    ) -> Vec<uuid::Uuid> {
        runtime
            .tasks_referencing(proof_ref)
            .await
            .into_iter()
            .filter(|record| {
                !matches!(
                    record.runner_status,
                    RunnerStatus::Failed | RunnerStatus::Cancelled
                )
            })
            .map(|record| record.incarnation_id)
            .collect()
    }
