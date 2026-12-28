mod config;
mod retry;
mod types;

pub use config::{SchedulerConfig, TaskExecutionPolicy};
pub use retry::RetryPolicy;
pub use types::{
    AttachOutcome, DetachMode, DetachOutcome, ExecutionGraph, ExecutionNode, NewTask,
    ProjectionTaskView, ProjectionView, TaskLease, TaskView, TaskViewState,
};

use crate::{Priority, RootOwner, TaskId, TaskStore, TaskStoreError};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

pub struct Scheduler<P, O: Clone, Id> {
    store: Arc<dyn TaskStore<P, O, Id>>,
    ready_notify: Arc<Notify>,
    // A lease transition can affect any active task watcher, so producers always broadcast here.
    lease_notify: Arc<Notify>,
    config: SchedulerConfig,
    _phantom: core::marker::PhantomData<fn(P, O)>,
}

impl<P, O: Clone, Id> Clone for Scheduler<P, O, Id> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            ready_notify: Arc::clone(&self.ready_notify),
            lease_notify: Arc::clone(&self.lease_notify),
            config: self.config.clone(),
            _phantom: core::marker::PhantomData,
        }
    }
}

/// Maximum number of tasks to promote/requeue per maintenance tick.
///
/// This bounds the amount of work done in a single tick so that a periodic
/// maintenance loop stays responsive (i.e. doesn't monopolize the executor or
/// hold store-internal locks for too long when there is a large backlog).
///
/// For high-throughput systems where scheduled tasks / expired leases can
/// accumulate faster than they are drained, this limit may become a bottleneck.
/// In that case, consider calling `maintenance_tick` more frequently or in a
/// loop until it returns `0`, or make this value configurable.
const MAINTENANCE_TICK_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskCompletionDisposition {
    Succeeded,
    Retrying,
    Failed,
    Stale,
}

impl TaskCompletionDisposition {
    #[must_use]
    pub const fn applied(self) -> bool {
        !matches!(self, Self::Stale)
    }
}

impl<P, O: Clone, Id> Scheduler<P, O, Id>
where
    P: Send + 'static,
    Id: Send + Sync + 'static,
{
    pub fn new<S>(store: S) -> Self
    where
        S: TaskStore<P, O, Id> + 'static,
    {
        Self::with_config(store, SchedulerConfig::default())
    }

    pub fn with_config<S>(store: S, config: SchedulerConfig) -> Self
    where
        S: TaskStore<P, O, Id> + 'static,
    {
        Self::from_arc_with_config(Arc::new(store), config)
    }

    pub fn from_arc_with_config(
        store: Arc<dyn TaskStore<P, O, Id>>,
        config: SchedulerConfig,
    ) -> Self {
        Self {
            store,
            ready_notify: Arc::new(Notify::new()),
            lease_notify: Arc::new(Notify::new()),
            config,
            _phantom: core::marker::PhantomData,
        }
    }

    /// Returns the notifier reserved for waking idle workers when ready work may exist.
    #[must_use]
    pub fn ready_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.ready_notify)
    }

    /// Returns the notifier broadcast after a running lease may have changed or disappeared.
    #[must_use]
    pub fn lease_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.lease_notify)
    }

    #[must_use]
    pub const fn config(&self) -> &SchedulerConfig {
        &self.config
    }

    fn notify_ready_workers(&self) {
        // Order is load-bearing: wake every registered worker first, then retain one permit for
        // the gap between `run_one` observing an empty queue and awaiting `notified()`.
        self.ready_notify.notify_waiters();
        self.ready_notify.notify_one();
    }
}

impl<P, O, Id> Scheduler<P, O, Id>
where
    P: Send + 'static,
    O: Clone + Send + 'static,
    Id: Clone + Eq + std::hash::Hash + Send + Sync + 'static,
{
    /// Atomically attaches one runtime root to its complete execution graph.
    ///
    /// # Errors
    ///
    /// Returns an error when the graph is invalid or conflicts with an existing task definition.
    pub async fn attach(
        &self,
        owner: RootOwner,
        graph: ExecutionGraph<P, Id>,
    ) -> Result<AttachOutcome, TaskStoreError>
    where
        P: PartialEq,
    {
        let outcome = self.store.attach_graph(owner, graph.nodes).await?;
        if outcome == AttachOutcome::Attached {
            self.notify_ready_workers();
        }
        Ok(outcome)
    }

    /// Atomically detaches one exact runtime-root incarnation from its execution graph.
    ///
    /// # Errors
    ///
    /// Returns an error when the projection ownership indexes are inconsistent.
    pub async fn detach(
        &self,
        owner: &RootOwner,
        mode: DetachMode,
    ) -> Result<DetachOutcome<Id>, TaskStoreError> {
        let outcome = self.store.detach_owner(owner, mode).await?;
        if outcome.detached {
            self.lease_notify.notify_waiters();
        }
        Ok(outcome)
    }

    /// Reads the process-local execution graph owned by one exact runtime-root incarnation.
    ///
    /// # Errors
    ///
    /// Returns an error when the projection ownership indexes are inconsistent.
    pub async fn inspect(
        &self,
        owner: &RootOwner,
    ) -> Result<Option<ProjectionView<Id>>, TaskStoreError> {
        self.store.inspect_owner(owner).await
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn submit(
        &self,
        id: TaskId<Id>,
        task: NewTask<P>,
        deps: Vec<TaskId<Id>>,
    ) -> Result<TaskId<Id>, TaskStoreError> {
        self.submit_with_execution_policy(id, task, deps, self.config.execution_policy())
            .await
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn submit_with_execution_policy(
        &self,
        id: TaskId<Id>,
        task: NewTask<P>,
        deps: Vec<TaskId<Id>>,
        execution_policy: TaskExecutionPolicy,
    ) -> Result<TaskId<Id>, TaskStoreError> {
        // Normalize dependency lists so duplicated inputs cannot strand a task in `Pending`.
        let deps = {
            let mut seen = HashSet::with_capacity(deps.len());
            deps.into_iter()
                .filter(|dep| seen.insert(dep.clone()))
                .collect()
        };

        let inserted = self
            .store
            .insert_task(
                id.clone(),
                task.payload,
                task.priority,
                deps,
                execution_policy,
            )
            .await?;
        if inserted && let Some(priority) = self.store.try_mark_ready(&id).await? {
            self.store.push_ready(priority, id.clone()).await?;
            self.notify_ready_workers();
        }

        Ok(id)
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn next_ready(
        &self,
        worker: &str,
    ) -> Result<Option<TaskLease<P, Id>>, TaskStoreError> {
        for prio in [Priority::High, Priority::Medium, Priority::Low] {
            let lease_token = format!("{worker}/{}", uuid::Uuid::new_v4());
            if let Some((id, payload, priority, attempt, execution_policy)) =
                self.store.pop_ready_and_take(prio, &lease_token).await?
            {
                return Ok(Some(TaskLease {
                    id,
                    payload,
                    priority,
                    attempt,
                    lease_token,
                    worker: worker.to_string(),
                    execution_policy,
                }));
            }
        }

        Ok(None)
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn complete(
        &self,
        lease: TaskLease<P, Id>,
        result: Result<O, String>,
    ) -> Result<bool, TaskStoreError> {
        Ok(self
            .complete_with_disposition(lease, result)
            .await?
            .applied())
    }

    /// Completes a running lease and reports whether it reached a terminal state or was retried.
    ///
    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn complete_with_disposition(
        &self,
        lease: TaskLease<P, Id>,
        result: Result<O, String>,
    ) -> Result<TaskCompletionDisposition, TaskStoreError> {
        match result {
            Ok(output) => Ok(if self.complete_success(lease, output).await? {
                TaskCompletionDisposition::Succeeded
            } else {
                TaskCompletionDisposition::Stale
            }),
            Err(error) => self.complete_failure(lease, error).await,
        }
    }

    async fn complete_success(
        &self,
        lease: TaskLease<P, Id>,
        output: O,
    ) -> Result<bool, TaskStoreError> {
        let TaskLease {
            id,
            attempt,
            lease_token,
            ..
        } = lease;

        let updated = self
            .store
            .complete_success_and_release_dependents_if_running(&id, &lease_token, attempt, output)
            .await?;
        if !updated {
            return Ok(false);
        }

        self.notify_ready_workers();
        self.lease_notify.notify_waiters();

        Ok(true)
    }

    async fn complete_failure(
        &self,
        lease: TaskLease<P, Id>,
        error: String,
    ) -> Result<TaskCompletionDisposition, TaskStoreError> {
        let Some(delay) = lease.execution_policy.retry.retry_delay(lease.attempt) else {
            return Ok(if self.fail_completed_lease(lease, error).await? {
                TaskCompletionDisposition::Failed
            } else {
                TaskCompletionDisposition::Stale
            });
        };

        let updated = match retry_schedule(delay) {
            RetrySchedule::Now => self.retry_now(lease).await,
            RetrySchedule::At(next_ready_at_ms) => {
                self.retry_later(lease, error, next_ready_at_ms).await
            }
        }?;
        Ok(if updated {
            TaskCompletionDisposition::Retrying
        } else {
            TaskCompletionDisposition::Stale
        })
    }

    async fn retry_now(&self, lease: TaskLease<P, Id>) -> Result<bool, TaskStoreError> {
        let updated = self
            .store
            .retry_now_if_running(
                lease.id,
                &lease.lease_token,
                lease.attempt,
                lease.priority,
                lease.payload,
            )
            .await?;
        if !updated {
            return Ok(false);
        }
        self.notify_ready_workers();
        self.lease_notify.notify_waiters();
        Ok(true)
    }

    async fn retry_later(
        &self,
        lease: TaskLease<P, Id>,
        error: String,
        next_ready_at_ms: u64,
    ) -> Result<bool, TaskStoreError> {
        let updated = self
            .store
            .retry_later_if_running(
                lease.id,
                &lease.lease_token,
                lease.attempt,
                error,
                lease.payload,
                next_ready_at_ms,
            )
            .await?;
        if !updated {
            return Ok(false);
        }
        self.lease_notify.notify_waiters();
        Ok(true)
    }

    async fn fail_completed_lease(
        &self,
        lease: TaskLease<P, Id>,
        error: String,
    ) -> Result<bool, TaskStoreError> {
        let updated = self
            .store
            .complete_failure_and_fail_dependents_if_running(
                &lease.id,
                &lease.lease_token,
                lease.attempt,
                error,
                "dependency failed".to_string(),
            )
            .await?;
        if !updated {
            return Ok(false);
        }
        self.lease_notify.notify_waiters();
        Ok(true)
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn renew_lease(&self, lease: &TaskLease<P, Id>) -> Result<bool, TaskStoreError> {
        self.store
            .renew_lease(&lease.id, &lease.lease_token, lease.attempt)
            .await
    }

    /// Atomically checkpoints a replacement payload while the caller still owns the lease.
    ///
    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn checkpoint_payload(
        &self,
        lease: &TaskLease<P, Id>,
        payload: P,
        execution_policy: TaskExecutionPolicy,
    ) -> Result<bool, TaskStoreError> {
        self.store
            .checkpoint_payload_if_running(
                &lease.id,
                &lease.lease_token,
                lease.attempt,
                payload,
                execution_policy,
            )
            .await
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn cancel(&self, id: TaskId<Id>) -> Result<(), TaskStoreError> {
        self.store
            .cancel_and_fail_dependents(&id, "dependency cancelled".to_string())
            .await?;
        self.lease_notify.notify_waiters();

        Ok(())
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn remove(&self, id: TaskId<Id>) -> Result<(), TaskStoreError> {
        let _ = self.store.remove_task(&id).await?;
        self.lease_notify.notify_waiters();
        Ok(())
    }

    /// Returns tasks that currently depend on `id` in the shared task store.
    ///
    /// # Errors
    ///
    /// Returns `TaskStoreError` when the underlying store cannot read dependency edges.
    pub async fn dependents_of(&self, id: &TaskId<Id>) -> Result<Vec<TaskId<Id>>, TaskStoreError> {
        self.store.dependents_of(id).await
    }

    /// Returns the durable payload currently owned by `id`.
    ///
    /// # Errors
    ///
    /// Returns `TaskStoreError` when the underlying store cannot read the payload.
    pub async fn payload(&self, id: &TaskId<Id>) -> Result<Option<P>, TaskStoreError>
    where
        P: Clone,
    {
        self.store.get_payload(id).await
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn get(&self, id: TaskId<Id>) -> Result<Option<TaskView<O, Id>>, TaskStoreError> {
        let Some((state, priority)) = self.store.get_view(&id).await? else {
            return Ok(None);
        };
        Ok(Some(TaskView {
            id,
            state,
            priority,
        }))
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if underlying store fails.
    pub async fn get_state(
        &self,
        id: TaskId<Id>,
    ) -> Result<Option<TaskViewState<Id>>, TaskStoreError> {
        let Some((state, priority)) = self.store.get_view_state(&id).await? else {
            return Ok(None);
        };
        Ok(Some(TaskViewState {
            id,
            state,
            priority,
        }))
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if underlying store fails.
    pub async fn list(&self) -> Result<Vec<TaskViewState<Id>>, TaskStoreError> {
        self.store.list_view_states().await.map(|views| {
            views
                .into_iter()
                .map(|(id, state, priority)| TaskViewState {
                    id,
                    state,
                    priority,
                })
                .collect()
        })
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn maintenance_tick(&self) -> Result<usize, TaskStoreError> {
        self.maintenance_tick_at(now_millis()).await
    }

    /// # Errors
    ///
    /// Returns `TaskStoreError` if the underlying store fails.
    pub async fn maintenance_tick_at(&self, now_ms: u64) -> Result<usize, TaskStoreError> {
        let moved_scheduled = self
            .store
            .promote_scheduled(now_ms, MAINTENANCE_TICK_LIMIT)
            .await?;
        let moved_leases = self
            .store
            .requeue_expired_leases(now_ms, MAINTENANCE_TICK_LIMIT)
            .await?;
        let moved = moved_scheduled + moved_leases;
        if moved > 0 {
            self.notify_ready_workers();
        }
        if moved_leases > 0 {
            self.lease_notify.notify_waiters();
        }
        Ok(moved)
    }
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};

    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or_default()
}

enum RetrySchedule {
    Now,
    At(u64),
}

fn retry_schedule(delay: Duration) -> RetrySchedule {
    let now_ms = now_millis();
    if delay == Duration::ZERO {
        return RetrySchedule::Now;
    }

    let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
    let next_ready_at_ms = now_ms.saturating_add(delay_ms);
    RetrySchedule::At(next_ready_at_ms)
}

#[cfg(test)]
mod projection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryStore, StoreResult, TaskState};

    type TestId = u64;
    type TestTaskId = TaskId<TestId>;
    type TestScheduler = Scheduler<&'static str, &'static str, TestId>;

    fn test_id(value: u64) -> TestTaskId {
        TaskId::new(value)
    }

    struct BuggyTakeStore<P, O> {
        inner: MemoryStore<P, O, TestId>,
    }

    #[async_trait::async_trait]
    impl<P: Clone + Send + 'static, O: Clone + Send + 'static> TaskStore<P, O, TestId>
        for BuggyTakeStore<P, O>
    {
        async fn attach_graph(
            &self,
            owner: RootOwner,
            nodes: Vec<ExecutionNode<P, TestId>>,
        ) -> crate::StoreResult<AttachOutcome>
        where
            P: PartialEq,
        {
            self.inner.attach_graph(owner, nodes).await
        }

        async fn detach_owner(
            &self,
            owner: &RootOwner,
            mode: DetachMode,
        ) -> crate::StoreResult<DetachOutcome<TestId>> {
            self.inner.detach_owner(owner, mode).await
        }

        async fn inspect_owner(
            &self,
            owner: &RootOwner,
        ) -> crate::StoreResult<Option<ProjectionView<TestId>>> {
            self.inner.inspect_owner(owner).await
        }

        async fn insert_task(
            &self,
            id: TestTaskId,
            payload: P,
            prio: Priority,
            deps: Vec<TestTaskId>,
            execution_policy: TaskExecutionPolicy,
        ) -> crate::StoreResult<bool> {
            self.inner
                .insert_task(id, payload, prio, deps, execution_policy)
                .await
        }

        async fn get_state(
            &self,
            id: &TestTaskId,
        ) -> crate::StoreResult<Option<TaskState<O, TestId>>> {
            self.inner.get_state(id).await
        }

        async fn set_state_if_running(
            &self,
            id: &TestTaskId,
            lease_token: &str,
            attempt: u32,
            state: TaskState<O, TestId>,
            payload: Option<P>,
        ) -> crate::StoreResult<bool> {
            self.inner
                .set_state_if_running(id, lease_token, attempt, state, payload)
                .await
        }

        async fn complete_success_and_release_dependents_if_running(
            &self,
            id: &TestTaskId,
            lease_token: &str,
            attempt: u32,
            output: O,
        ) -> crate::StoreResult<bool> {
            self.inner
                .complete_success_and_release_dependents_if_running(
                    id,
                    lease_token,
                    attempt,
                    output,
                )
                .await
        }

        async fn complete_failure_and_fail_dependents_if_running(
            &self,
            id: &TestTaskId,
            lease_token: &str,
            attempt: u32,
            error: String,
            dependent_error: String,
        ) -> crate::StoreResult<bool> {
            self.inner
                .complete_failure_and_fail_dependents_if_running(
                    id,
                    lease_token,
                    attempt,
                    error,
                    dependent_error,
                )
                .await
        }

        async fn cancel_and_fail_dependents(
            &self,
            id: &TestTaskId,
            dependent_error: String,
        ) -> crate::StoreResult<bool> {
            self.inner
                .cancel_and_fail_dependents(id, dependent_error)
                .await
        }

        async fn get_view(
            &self,
            id: &TestTaskId,
        ) -> crate::StoreResult<Option<(TaskState<O, TestId>, Priority)>> {
            self.inner.get_view(id).await
        }

        async fn get_view_state(
            &self,
            id: &TestTaskId,
        ) -> crate::StoreResult<Option<(crate::TaskStateKind, Priority)>> {
            self.inner.get_view_state(id).await
        }

        async fn list_view_states(
            &self,
        ) -> crate::StoreResult<Vec<(TestTaskId, crate::TaskStateKind, Priority)>> {
            self.inner.list_view_states().await
        }

        async fn dependents_of(&self, dep: &TestTaskId) -> crate::StoreResult<Vec<TestTaskId>> {
            self.inner.dependents_of(dep).await
        }

        async fn try_mark_ready(&self, id: &TestTaskId) -> crate::StoreResult<Option<Priority>> {
            self.inner.try_mark_ready(id).await
        }

        async fn push_ready(&self, prio: Priority, id: TestTaskId) -> crate::StoreResult<()> {
            self.inner.push_ready(prio, id).await
        }

        async fn pop_ready(&self, prio: Priority) -> crate::StoreResult<Option<TestTaskId>> {
            self.inner.pop_ready(prio).await
        }

        async fn take_ready(
            &self,
            _id: &TestTaskId,
            _lease_token: &str,
        ) -> crate::StoreResult<Option<(P, Priority, u32, TaskExecutionPolicy)>> {
            Ok(None)
        }

        async fn pop_ready_and_take(
            &self,
            prio: Priority,
            lease_token: &str,
        ) -> crate::StoreResult<Option<(TestTaskId, P, Priority, u32, TaskExecutionPolicy)>>
        {
            self.inner.pop_ready_and_take(prio, lease_token).await
        }

        async fn put_payload(&self, id: &TestTaskId, payload: P) -> crate::StoreResult<()> {
            self.inner.put_payload(id, payload).await
        }

        async fn checkpoint_payload_if_running(
            &self,
            id: &TestTaskId,
            lease_token: &str,
            attempt: u32,
            payload: P,
            execution_policy: TaskExecutionPolicy,
        ) -> crate::StoreResult<bool> {
            self.inner
                .checkpoint_payload_if_running(id, lease_token, attempt, payload, execution_policy)
                .await
        }

        async fn renew_lease(
            &self,
            id: &TestTaskId,
            lease_token: &str,
            attempt: u32,
        ) -> crate::StoreResult<bool> {
            self.inner.renew_lease(id, lease_token, attempt).await
        }

        async fn schedule(&self, id: TestTaskId, not_before_ms: u64) -> crate::StoreResult<()> {
            self.inner.schedule(id, not_before_ms).await
        }

        async fn promote_scheduled(&self, now_ms: u64, limit: usize) -> crate::StoreResult<usize> {
            self.inner.promote_scheduled(now_ms, limit).await
        }

        async fn requeue_expired_leases(
            &self,
            now_ms: u64,
            limit: usize,
        ) -> crate::StoreResult<usize> {
            self.inner.requeue_expired_leases(now_ms, limit).await
        }

        async fn remove_task(&self, id: &TestTaskId) -> crate::StoreResult<bool> {
            self.inner.remove_task(id).await
        }
    }

    /// One task of a test graph: id, priority, payload and dependencies.
    type TestTask<'a> = (TestId, Priority, &'static str, &'a [TestId]);

    fn short_lease_scheduler() -> TestScheduler {
        Scheduler::with_config(
            MemoryStore::with_lease(Duration::from_millis(1)),
            SchedulerConfig {
                lease_duration: Duration::from_millis(1),
                retry: RetryPolicy::None,
            },
        )
    }

    /// Attaches `tasks` as one graph under a new root owner.
    async fn attach(sched: &TestScheduler, tasks: &[TestTask<'_>]) -> StoreResult<RootOwner> {
        let owner = RootOwner::new("root", uuid::Uuid::new_v4());
        let nodes = tasks
            .iter()
            .map(|&(id, priority, payload, dependencies)| ExecutionNode {
                id: test_id(id),
                task: NewTask { priority, payload },
                dependencies: dependencies.iter().copied().map(test_id).collect(),
                execution_policy: sched.config().execution_policy(),
            })
            .collect();
        let outcome = sched
            .attach(owner.clone(), ExecutionGraph::new(nodes))
            .await?;
        assert_eq!(outcome, AttachOutcome::Attached);
        Ok(owner)
    }

    async fn lease(
        sched: &TestScheduler,
        worker: &str,
    ) -> StoreResult<TaskLease<&'static str, TestId>> {
        sched.next_ready(worker).await?.ok_or_else(|| {
            TaskStoreError::corrupt_msg(format!("expected a ready task for worker {worker}"))
        })
    }

    async fn state(
        sched: &TestScheduler,
        id: TestId,
    ) -> StoreResult<TaskState<&'static str, TestId>> {
        let view = sched.get(test_id(id)).await?;
        view.map(|view| view.state)
            .ok_or_else(|| TaskStoreError::corrupt_msg(format!("expected a view of task {id}")))
    }

    async fn tick_ten_seconds_later(sched: &TestScheduler) -> StoreResult<usize> {
        sched
            .maintenance_tick_at(super::now_millis().saturating_add(10_000))
            .await
    }

    #[tokio::test]
    async fn next_ready_uses_atomic_store_take_when_available() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(BuggyTakeStore {
            inner: MemoryStore::new(),
        });
        attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;

        assert!(sched.next_ready("w").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn next_ready_orders_by_priority_before_sort_prefix() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(
            &sched,
            &[(1, Priority::Low, "a", &[]), (2, Priority::High, "b", &[])],
        )
        .await?;

        assert_eq!(lease(&sched, "w").await?.id, test_id(2));
        assert_eq!(lease(&sched, "w").await?.id, test_id(1));
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_dependencies_do_not_block_dependents() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(
            &sched,
            &[
                (1, Priority::Medium, "a", &[]),
                (2, Priority::High, "b", &[1, 1]),
            ],
        )
        .await?;

        let dependency = lease(&sched, "w").await?;
        assert_eq!(dependency.id, test_id(1));
        sched.complete(dependency, Ok("ok")).await?;

        assert_eq!(lease(&sched, "w").await?.id, test_id(2));
        Ok(())
    }

    #[tokio::test]
    async fn dependent_enters_ready_after_all_deps_complete() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(
            &sched,
            &[
                (1, Priority::Medium, "a1", &[]),
                (2, Priority::Medium, "a2", &[]),
                (3, Priority::High, "b", &[1, 2]),
            ],
        )
        .await?;

        let t1 = lease(&sched, "w").await?;
        assert_ne!(t1.id, test_id(3));
        let t2 = lease(&sched, "w").await?;
        assert_ne!(t2.id, test_id(3));
        assert!(sched.next_ready("w").await?.is_none());

        sched.complete(t1, Ok("ok")).await?;
        assert!(sched.next_ready("w").await?.is_none());

        sched.complete(t2, Ok("ok")).await?;
        assert_eq!(lease(&sched, "w").await?.id, test_id(3));
        Ok(())
    }

    #[tokio::test]
    async fn dependent_attached_after_completed_dep_is_ready_immediately() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;

        let dependency = lease(&sched, "w").await?;
        assert_eq!(dependency.id, test_id(1));
        sched.complete(dependency, Ok("ok")).await?;

        attach(
            &sched,
            &[
                (1, Priority::Medium, "a", &[]),
                (2, Priority::High, "b", &[1]),
            ],
        )
        .await?;
        assert_eq!(lease(&sched, "w").await?.id, test_id(2));
        Ok(())
    }

    #[tokio::test]
    async fn dependent_attached_after_failed_dep_is_failed_immediately() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;

        let dependency = lease(&sched, "w").await?;
        assert_eq!(dependency.id, test_id(1));
        sched.complete(dependency, Err("boom".to_string())).await?;

        attach(
            &sched,
            &[
                (1, Priority::Medium, "a", &[]),
                (2, Priority::High, "b", &[1]),
            ],
        )
        .await?;
        assert!(matches!(state(&sched, 2).await?, TaskState::Failed { .. }));
        Ok(())
    }

    #[tokio::test]
    async fn failure_propagates_transitively() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(
            &sched,
            &[
                (1, Priority::Low, "a", &[]),
                (2, Priority::Medium, "b", &[1]),
                (3, Priority::High, "c", &[2]),
            ],
        )
        .await?;

        let root = lease(&sched, "w").await?;
        assert_eq!(root.id, test_id(1));
        sched.complete(root, Err("boom".to_string())).await?;

        assert!(matches!(state(&sched, 2).await?, TaskState::Failed { .. }));
        assert!(matches!(state(&sched, 3).await?, TaskState::Failed { .. }));
        Ok(())
    }

    #[tokio::test]
    async fn cancel_propagates_to_dependents() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(
            &sched,
            &[
                (1, Priority::Low, "a", &[]),
                (2, Priority::Medium, "b", &[1]),
            ],
        )
        .await?;

        sched.detach(&owner, DetachMode::Cancel).await?;
        assert!(matches!(state(&sched, 2).await?, TaskState::Failed { .. }));
        Ok(())
    }

    #[tokio::test]
    async fn cancel_is_terminal_even_if_worker_completes_late() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;
        let running = lease(&sched, "w").await?;
        assert_eq!(running.id, test_id(1));

        sched.detach(&owner, DetachMode::Cancel).await?;
        sched.complete(running, Ok("late-ok")).await?;

        assert!(matches!(state(&sched, 1).await?, TaskState::Cancelled));
        Ok(())
    }

    #[tokio::test]
    async fn cancel_after_success_is_noop() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;
        let running = lease(&sched, "w").await?;
        assert_eq!(running.id, test_id(1));

        sched.complete(running, Ok("ok")).await?;
        sched.detach(&owner, DetachMode::Cancel).await?;

        assert!(matches!(
            state(&sched, 1).await?,
            TaskState::Succeeded { .. }
        ));
        Ok(())
    }

    #[tokio::test]
    async fn cancel_ready_then_reattach_same_high_id_removes_stale_entry() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(&sched, &[(1, Priority::High, "a", &[])]).await?;
        sched.detach(&owner, DetachMode::Cancel).await?;

        attach(&sched, &[(2, Priority::High, "b", &[])]).await?;
        attach(&sched, &[(1, Priority::High, "a", &[])]).await?;

        let first = lease(&sched, "w").await?;
        assert_eq!(first.id, test_id(1));
        assert_eq!(first.payload, "a");
        let second = lease(&sched, "w").await?;
        assert_eq!(second.id, test_id(2));
        assert_eq!(second.payload, "b");
        assert!(sched.next_ready("w").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn memory_store_requeues_task_after_lease_expires() -> StoreResult<()> {
        let sched = short_lease_scheduler();
        attach(&sched, &[(1, Priority::Medium, "a", &[])]).await?;

        let lease1 = lease(&sched, "w1").await?;
        assert_eq!(lease1.id, test_id(1));
        assert_eq!(lease1.attempt, 1);

        tick_ten_seconds_later(&sched).await?;

        let lease2 = lease(&sched, "w2").await?;
        assert_eq!(lease2.id, test_id(1));
        assert_eq!(lease2.attempt, 2);
        Ok(())
    }

    #[tokio::test]
    async fn checkpointed_payload_survives_lease_expiry() -> StoreResult<()> {
        let sched = short_lease_scheduler();
        attach(&sched, &[(1, Priority::Medium, "prove", &[])]).await?;
        let running = lease(&sched, "w1").await?;

        assert!(
            sched
                .checkpoint_payload(&running, "publish", running.execution_policy.clone())
                .await?
        );
        tick_ten_seconds_later(&sched).await?;

        let recovered = lease(&sched, "w2").await?;
        assert_eq!(recovered.id, test_id(1));
        assert_eq!(recovered.payload, "publish");
        Ok(())
    }

    #[tokio::test]
    async fn expired_high_leases_requeue_in_lease_order() -> StoreResult<()> {
        let sched = short_lease_scheduler();
        attach(
            &sched,
            &[(1, Priority::High, "a", &[]), (2, Priority::High, "b", &[])],
        )
        .await?;

        assert_eq!(lease(&sched, "w1").await?.id, test_id(1));
        assert_eq!(lease(&sched, "w2").await?.id, test_id(2));

        tick_ten_seconds_later(&sched).await?;

        assert_eq!(lease(&sched, "w3").await?.id, test_id(1));
        assert_eq!(lease(&sched, "w4").await?.id, test_id(2));
        Ok(())
    }

    #[tokio::test]
    async fn stale_completion_is_ignored_after_task_is_reacquired() -> StoreResult<()> {
        let sched = short_lease_scheduler();
        attach(
            &sched,
            &[
                (1, Priority::Medium, "a", &[]),
                (2, Priority::High, "dependent", &[1]),
            ],
        )
        .await?;

        let lease1 = lease(&sched, "w").await?;
        assert_eq!(lease1.id, test_id(1));
        assert_eq!(lease1.attempt, 1);

        // Force the lease to expire and requeue the task.
        tick_ten_seconds_later(&sched).await?;

        let lease2 = lease(&sched, "w").await?;
        assert_eq!(lease2.id, test_id(1));
        assert_eq!(lease2.attempt, 2);

        // Complete in the wrong order: the stale lease completes after the task was
        // already re-leased. The stale completion must not win.
        let stale_completed = sched.complete(lease1, Ok("old")).await?;
        assert!(!stale_completed);
        assert!(sched.next_ready("w").await?.is_none());

        let completed = sched.complete(lease2, Ok("new")).await?;
        assert!(completed);

        assert_eq!(
            state(&sched, 1).await?,
            TaskState::Succeeded { output: "new" }
        );
        assert_eq!(lease(&sched, "w").await?.id, test_id(2));
        Ok(())
    }

    #[tokio::test]
    async fn retry_defers_dependent_failure_until_exhausted() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::with_config(
            MemoryStore::new(),
            SchedulerConfig {
                lease_duration: Duration::from_secs(60),
                retry: RetryPolicy::Fixed {
                    max_attempts: 3,
                    delay: Duration::ZERO,
                },
            },
        );
        attach(
            &sched,
            &[
                (1, Priority::Medium, "a", &[]),
                (2, Priority::High, "b", &[1]),
            ],
        )
        .await?;

        for attempt in 1..=3 {
            let running = lease(&sched, "w").await?;
            assert_eq!(running.id, test_id(1));
            assert_eq!(running.attempt, attempt);
            let disposition = sched
                .complete_with_disposition(running, Err("boom".to_string()))
                .await?;
            assert_eq!(
                disposition,
                if attempt < 3 {
                    TaskCompletionDisposition::Retrying
                } else {
                    TaskCompletionDisposition::Failed
                }
            );
        }

        assert!(matches!(state(&sched, 1).await?, TaskState::Failed { .. }));
        assert!(matches!(state(&sched, 2).await?, TaskState::Failed { .. }));
        Ok(())
    }

    #[tokio::test]
    async fn task_execution_policy_overrides_default_retry_behavior() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::with_config(
            MemoryStore::new(),
            SchedulerConfig {
                lease_duration: Duration::from_secs(60),
                retry: RetryPolicy::Exponential {
                    max_attempts: 5,
                    base_delay: Duration::from_secs(1),
                    max_delay: Duration::from_secs(30),
                },
            },
        );
        let execution_policy = TaskExecutionPolicy {
            lease_duration: Duration::from_secs(600),
            retry: RetryPolicy::None,
        };
        let node = ExecutionNode {
            id: test_id(9),
            task: NewTask {
                priority: Priority::Medium,
                payload: "custom",
            },
            dependencies: vec![],
            execution_policy: execution_policy.clone(),
        };
        let owner = RootOwner::new("root", uuid::Uuid::new_v4());
        sched.attach(owner, ExecutionGraph::new(vec![node])).await?;

        let running = lease(&sched, "w").await?;
        assert_eq!(running.id, test_id(9));
        assert_eq!(running.execution_policy, execution_policy);
        sched.complete(running, Err("boom".to_string())).await?;

        assert!(matches!(state(&sched, 9).await?, TaskState::Failed { .. }));
        Ok(())
    }

    #[tokio::test]
    async fn reattach_unowned_failed_task_requeues_same_id() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(&sched, &[(1, Priority::High, "a", &[])]).await?;

        let failed = lease(&sched, "w").await?;
        assert_eq!(failed.id, test_id(1));
        sched.complete(failed, Err("boom".to_string())).await?;
        assert!(matches!(state(&sched, 1).await?, TaskState::Failed { .. }));

        sched.detach(&owner, DetachMode::Cancel).await?;
        attach(&sched, &[(1, Priority::High, "a", &[])]).await?;

        let requeued = lease(&sched, "w2").await?;
        assert_eq!(requeued.id, test_id(1));
        assert_eq!(requeued.priority, Priority::High);
        assert_eq!(requeued.payload, "a");
        assert_eq!(requeued.attempt, 1);
        Ok(())
    }

    #[tokio::test]
    async fn stale_lease_cannot_complete_removed_and_recreated_task() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let owner = attach(&sched, &[(1, Priority::Medium, "first", &[])]).await?;
        let stale = lease(&sched, "same-worker").await?;

        sched.detach(&owner, DetachMode::Remove).await?;
        attach(&sched, &[(1, Priority::High, "replacement", &[])]).await?;
        let replacement = lease(&sched, "same-worker").await?;
        assert_eq!(replacement.priority, Priority::High);
        assert_eq!(replacement.payload, "replacement");
        assert_ne!(stale.lease_token, replacement.lease_token);

        assert_eq!(
            sched
                .complete_with_disposition(stale, Err("stale failure".to_string()))
                .await?,
            TaskCompletionDisposition::Stale
        );
        assert!(matches!(state(&sched, 1).await?, TaskState::Running { .. }));

        assert_eq!(
            sched
                .complete_with_disposition(replacement, Ok("replacement-output"))
                .await?,
            TaskCompletionDisposition::Succeeded
        );
        Ok(())
    }

    #[tokio::test]
    async fn reattach_unowned_failed_task_rebuilds_dependency_edges() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let graph: &[TestTask<'_>] = &[
            (1, Priority::Medium, "failed-dep", &[]),
            (2, Priority::Medium, "other-dep", &[]),
            (3, Priority::High, "task", &[1, 2]),
        ];
        let owner = attach(&sched, graph).await?;

        let failed_dep = lease(&sched, "w").await?;
        assert_eq!(failed_dep.id, test_id(1));
        sched.complete(failed_dep, Err("boom".to_string())).await?;
        assert!(matches!(state(&sched, 3).await?, TaskState::Failed { .. }));

        sched.detach(&owner, DetachMode::Cancel).await?;
        attach(&sched, graph).await?;

        // An edge left over from the first graph would count one completion twice.
        let retried_dep = lease(&sched, "w").await?;
        assert_eq!(retried_dep.id, test_id(1));
        sched.complete(retried_dep, Ok("ok")).await?;
        let other_dep = lease(&sched, "w").await?;
        assert_eq!(other_dep.id, test_id(2));
        assert!(sched.next_ready("w").await?.is_none());

        sched.complete(other_dep, Ok("ok")).await?;

        let ready = lease(&sched, "w").await?;
        assert_eq!(ready.id, test_id(3));
        assert_eq!(ready.payload, "task");
        Ok(())
    }

    #[tokio::test]
    async fn recreated_task_ignores_its_old_dependency_edges() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        attach(&sched, &[(1, Priority::Low, "old-dep", &[])]).await?;
        let owner = attach(
            &sched,
            &[
                (1, Priority::Low, "old-dep", &[]),
                (2, Priority::High, "first", &[1]),
            ],
        )
        .await?;
        sched.detach(&owner, DetachMode::Remove).await?;

        attach(
            &sched,
            &[
                (3, Priority::Low, "new-dep", &[]),
                (2, Priority::High, "second", &[3]),
            ],
        )
        .await?;

        let old_dep = lease(&sched, "w").await?;
        assert_eq!(old_dep.id, test_id(1));
        sched.complete(old_dep, Ok("old-ok")).await?;
        let new_dep = lease(&sched, "w").await?;
        assert_eq!(new_dep.id, test_id(3));
        assert!(sched.next_ready("w").await?.is_none());

        sched.complete(new_dep, Ok("new-ok")).await?;

        let ready = lease(&sched, "w").await?;
        assert_eq!(ready.id, test_id(2));
        assert_eq!(ready.payload, "second");
        Ok(())
    }

    #[test]
    fn exponential_retry_delay_saturates_without_shift_overflow() {
        let policy = RetryPolicy::Exponential {
            max_attempts: u32::MAX,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(250),
        };

        assert_eq!(policy.retry_delay(1_000), Some(Duration::from_millis(250)));
    }

    #[tokio::test]
    async fn attach_wakes_every_parked_consumer_and_retains_a_ready_permit() -> StoreResult<()> {
        const CONSUMER_COUNT: usize = 3;

        let sched: Scheduler<&'static str, (), TestId> = Scheduler::new(MemoryStore::new());
        let ready_notify = sched.ready_notifier();
        let parked = std::sync::Arc::new(tokio::sync::Barrier::new(CONSUMER_COUNT + 1));
        let mut consumers = tokio::task::JoinSet::new();

        for worker in 0..CONSUMER_COUNT {
            let sched = sched.clone();
            let ready_notify = ready_notify.clone();
            let parked = parked.clone();
            consumers.spawn(async move {
                let notified = ready_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                parked.wait().await;
                notified.await;
                sched
                    .next_ready(&format!("consumer-{worker}"))
                    .await
                    .expect("consumer should read the ready queue")
                    .expect("a woken consumer should acquire one task")
                    .id
            });
        }

        parked.wait().await;
        let graph = ExecutionGraph::new(
            (0..CONSUMER_COUNT)
                .map(|index| ExecutionNode {
                    id: test_id(u64::try_from(index + 1).expect("small fixture id")),
                    task: NewTask {
                        priority: Priority::Medium,
                        payload: "independent",
                    },
                    dependencies: Vec::new(),
                    execution_policy: sched.config().execution_policy(),
                })
                .collect(),
        );
        assert_eq!(
            sched
                .attach(RootOwner::new("fan-out", uuid::Uuid::new_v4()), graph)
                .await?,
            AttachOutcome::Attached
        );

        let acquired = tokio::time::timeout(Duration::from_millis(250), async {
            let mut acquired = std::collections::HashSet::new();
            while let Some(result) = consumers.join_next().await {
                acquired.insert(result.expect("consumer should not panic"));
            }
            acquired
        })
        .await
        .expect("all parked consumers should be woken by one graph attach");
        assert_eq!(acquired.len(), CONSUMER_COUNT);

        tokio::time::timeout(Duration::from_millis(100), ready_notify.notified())
            .await
            .expect("ready notification should retain one permit after the broadcast");
        Ok(())
    }

    #[tokio::test]
    async fn scheduled_promotion_does_not_broadcast_a_lease_change() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::with_config(
            MemoryStore::new(),
            SchedulerConfig {
                lease_duration: Duration::from_mins(1),
                retry: RetryPolicy::Fixed {
                    max_attempts: 2,
                    delay: Duration::from_millis(1),
                },
            },
        );
        attach(&sched, &[(1, Priority::Medium, "retry", &[])]).await?;
        let running = lease(&sched, "worker").await?;
        assert_eq!(
            sched
                .complete_with_disposition(running, Err("retry later".to_string()))
                .await?,
            TaskCompletionDisposition::Retrying
        );

        let lease_notify = sched.lease_notifier();
        let lease_watcher = lease_notify.notified();
        tokio::pin!(lease_watcher);
        lease_watcher.as_mut().enable();

        assert_eq!(tick_ten_seconds_later(&sched).await?, 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut lease_watcher)
                .await
                .is_err(),
            "promoting scheduled work must not wake lease watchers"
        );
        assert!(sched.next_ready("worker").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn expired_lease_maintenance_broadcasts_a_lease_change() -> StoreResult<()> {
        let sched = short_lease_scheduler();
        attach(&sched, &[(1, Priority::Medium, "lease", &[])]).await?;
        let _lease = lease(&sched, "worker").await?;

        let lease_notify = sched.lease_notifier();
        let lease_watcher = lease_notify.notified();
        tokio::pin!(lease_watcher);
        lease_watcher.as_mut().enable();

        assert_eq!(tick_ten_seconds_later(&sched).await?, 1);
        tokio::time::timeout(Duration::from_millis(100), &mut lease_watcher)
            .await
            .expect("expired lease maintenance should wake lease watchers");
        assert!(sched.next_ready("worker").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn cancel_broadcasts_lease_change_without_waking_ready_workers() -> StoreResult<()> {
        let sched: TestScheduler = Scheduler::new(MemoryStore::new());
        let first_owner = attach(&sched, &[(1, Priority::Medium, "task", &[])]).await?;
        attach(&sched, &[(2, Priority::Medium, "task", &[])]).await?;
        // The ready notifications from both attaches coalesce into one stored permit; drain it
        // before registering the idle worker below so cancellation is the only possible wakeup.
        tokio::time::timeout(
            Duration::from_millis(100),
            sched.ready_notifier().notified(),
        )
        .await
        .map_err(|_| TaskStoreError::corrupt_msg("stored ready permit was missing"))?;
        assert_eq!(lease(&sched, "first").await?.id, test_id(1));
        assert_eq!(lease(&sched, "second").await?.id, test_id(2));

        let lease_notify = sched.lease_notifier();
        let first_watcher = lease_notify.notified();
        let second_watcher = lease_notify.notified();
        tokio::pin!(first_watcher);
        tokio::pin!(second_watcher);
        first_watcher.as_mut().enable();
        second_watcher.as_mut().enable();
        let ready_notify = sched.ready_notifier();
        let ready_worker = ready_notify.notified();
        tokio::pin!(ready_worker);
        ready_worker.as_mut().enable();

        sched.detach(&first_owner, DetachMode::Cancel).await?;

        tokio::time::timeout(Duration::from_millis(100), &mut first_watcher)
            .await
            .map_err(|_| TaskStoreError::corrupt_msg("first lease watcher was not notified"))?;
        tokio::time::timeout(Duration::from_millis(100), &mut second_watcher)
            .await
            .map_err(|_| TaskStoreError::corrupt_msg("second lease watcher was not notified"))?;
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut ready_worker)
                .await
                .is_err(),
            "cancellation must not wake an idle worker"
        );
        Ok(())
    }
}
