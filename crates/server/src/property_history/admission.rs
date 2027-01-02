//! Bound coordinated dashboard reads per application instance.
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};

pub(super) struct Frames {
    readers: Semaphore,
    waiting: Semaphore,
}

pub(super) struct Slot<'a> {
    _reader: SemaphorePermit<'a>,
    pub(super) waited: bool,
}

impl Frames {
    pub(super) fn new() -> Self {
        Self {
            readers: Semaphore::new(8),
            waiting: Semaphore::new(42),
        }
    }

    pub(super) async fn enter(&self, live: bool) -> Option<Slot<'_>> {
        if let Ok(reader) = self.readers.try_acquire() {
            return Some(Slot {
                _reader: reader,
                waited: false,
            });
        }
        if !live {
            return None;
        }
        // Keep only the validated request while queued. No database connection
        // or tenant history reservation is held across this await.
        let _waiting = self.waiting.try_acquire().ok()?;
        let reader = tokio::time::timeout(Duration::from_millis(750), self.readers.acquire())
            .await
            .ok()?
            .ok()?;
        Some(Slot {
            _reader: reader,
            waited: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll, Waker},
    };

    fn poll<F: Future>(task: Pin<&mut F>) -> Poll<F::Output> {
        task.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[tokio::test(start_paused = true)]
    async fn live_burst_waits_without_expanding_database_concurrency() {
        let frames = Frames::new();
        let mut active = Vec::new();
        for _ in 0..8 {
            active.push(frames.enter(true).await.unwrap());
        }
        let mut queued = Vec::new();
        for _ in 0..42 {
            let mut next = Box::pin(frames.enter(true));
            assert!(poll(next.as_mut()).is_pending());
            queued.push(next);
        }
        assert!(matches!(
            poll(Box::pin(frames.enter(true)).as_mut()),
            Poll::Ready(None)
        ));
        assert!(matches!(
            poll(Box::pin(frames.enter(false)).as_mut()),
            Poll::Ready(None)
        ));
        drop(active.pop());
        let next = queued.remove(0).await.unwrap();
        assert!(poll(queued[0].as_mut()).is_pending());
        drop(queued);
        drop(next);
        assert!(frames.enter(false).await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_and_timeout_return_waiting_capacity() {
        let frames = Frames::new();
        let mut active = Vec::new();
        for _ in 0..8 {
            active.push(frames.enter(false).await.unwrap());
        }
        let mut waiting = Vec::new();
        for _ in 0..42 {
            let mut task = Box::pin(frames.enter(true));
            assert!(poll(task.as_mut()).is_pending());
            waiting.push(task);
        }
        drop(waiting.pop());
        let mut replacement = Box::pin(frames.enter(true));
        assert!(poll(replacement.as_mut()).is_pending());
        tokio::time::advance(Duration::from_millis(750)).await;
        assert!(replacement.await.is_none());
        for task in waiting {
            assert!(task.await.is_none());
        }
        let mut after = Box::pin(frames.enter(true));
        assert!(poll(after.as_mut()).is_pending());
        drop(active);
        assert!(after.await.unwrap().waited);
        assert!(!frames.enter(true).await.unwrap().waited);
    }
}
