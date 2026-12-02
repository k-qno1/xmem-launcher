//! Moves job events onto the UI thread. Views subscribe on the UI thread (in their `install`); the sink from
//! `sink()` queues events and posts one `slint::invoke_from_event_loop` per batch, and `dispatch` hands each event
//! to every subscriber. Batching matters: a build or the shader preparation can send tens of thousands of lines a
//! second, and one posted task per line kept the event loop from ever reaching input and timers (the window froze).
use std::cell::RefCell;
use std::rc::Rc;

use crate::events::{Event, EventSink};

type Subscriber = Rc<dyn Fn(&Event)>;

thread_local! {
    static SUBSCRIBERS: RefCell<Vec<Subscriber>> = const { RefCell::new(Vec::new()) };
}

/// Called for every event, on the UI thread, for the rest of the program.
pub fn subscribe(f: impl Fn(&Event) + 'static) {
    SUBSCRIBERS.with(|s| s.borrow_mut().push(Rc::new(f)));
}

/// Hands `event` to every subscriber (tests; the sink hands over batches).
#[cfg(test)]
pub fn dispatch(event: &Event) {
    dispatch_all(std::slice::from_ref(event));
}

/// Hands a batch to every subscriber, in order. A subscriber may subscribe others; they see the next batch.
fn dispatch_all(events: &[Event]) {
    let subscribers: Vec<Subscriber> = SUBSCRIBERS.with(|s| s.borrow().clone());
    for event in events {
        for f in &subscribers {
            f(event);
        }
    }
}

/// The sink jobs send through.
pub fn sink() -> EventSink {
    batching(|task| {
        let _ = slint::invoke_from_event_loop(task);
    })
}

type Task = Box<dyn FnOnce() + Send>;

/// Queues events and calls `post` only when the queue was empty: the posted task takes everything queued by the
/// time it runs. Events keep their order.
fn batching(post: impl Fn(Task) + Send + Sync + 'static) -> EventSink {
    let queue = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Event>::new()));
    EventSink::new(move |event| {
        let first = {
            let mut pending = queue.lock().unwrap();
            pending.push(event);
            pending.len() == 1
        };
        if first {
            let queue = queue.clone();
            post(Box::new(move || {
                let batch = std::mem::take(&mut *queue.lock().unwrap());
                dispatch_all(&batch);
            }));
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_burst_of_events_is_one_task_and_keeps_its_order() {
        use super::*;
        use crate::jobs::JobId;
        let tasks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Task>::new()));
        let posted = tasks.clone();
        let sink = batching(move |task| posted.lock().unwrap().push(task));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let record = seen.clone();
        subscribe(move |event| {
            if let Event::Line {
                job: JobId(77),
                text,
            } = event
            {
                record.borrow_mut().push(text.clone());
            }
        });
        for n in 0..1000 {
            sink.send(Event::Line {
                job: JobId(77),
                text: n.to_string(),
            });
        }
        assert_eq!(
            tasks.lock().unwrap().len(),
            1,
            "one task for the whole burst"
        );
        let task = tasks.lock().unwrap().pop().unwrap();
        task();
        assert_eq!(seen.borrow().len(), 1000);
        assert_eq!(seen.borrow()[999], "999");
        // The queue was drained: the next event posts a new task.
        sink.send(Event::Line {
            job: JobId(77),
            text: "next".into(),
        });
        assert_eq!(tasks.lock().unwrap().len(), 1);
    }

    use super::*;
    use crate::jobs::JobId;
    use std::cell::Cell;

    #[test]
    fn every_subscriber_sees_each_event() {
        let count = Rc::new(Cell::new(0));
        for _ in 0..2 {
            let count = count.clone();
            subscribe(move |_| count.set(count.get() + 1));
        }
        dispatch(&Event::Line {
            job: JobId(1),
            text: "x".into(),
        });
        assert_eq!(count.get(), 2);
    }
}
