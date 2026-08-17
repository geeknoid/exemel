use super::{predicated_inputs, resumable_inputs};
use bytesbuf::mem::GlobalPool;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};
use exemel::xslt::{ExtensionFunctions, TransformationItem, TransformationOptions};
use std::hint;
use std::panic;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Barrier};
use std::thread::{self, JoinHandle};

const ROUNDS: usize = 4;
const RECORDS: usize = 500;

struct Worker {
    commands: SyncSender<Option<(usize, bool)>>,
    responses: Receiver<usize>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) struct ThreadInputs {
    workers: Vec<Worker>,
    start: Arc<Barrier>,
}

impl ThreadInputs {
    pub(crate) fn xpath(threads: usize) -> Self {
        let source = Arc::new(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                &predicated_inputs::PredicatedInputs::source_xml(RECORDS),
            ))
            .unwrap(),
        );
        let expected = Arc::new(
            source
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .enumerate()
                .filter(|(index, _)| !index.is_multiple_of(3))
                .map(|(_, item)| {
                    item.as_node()
                        .child_elements()
                        .next()
                        .unwrap()
                        .as_node()
                        .handle()
                })
                .collect::<Vec<_>>(),
        );
        let query = Arc::new(XPath::compile("//item[@id]/name").unwrap());
        let context = Context::new();
        // Warm before cloning so all workers share the resolved-test identity.
        for _ in 0..2 {
            let Value::Nodes(nodes) = query
                .evaluate_with(source.root().as_node(), &context)
                .unwrap()
            else {
                panic!("shared XPath must select nodes");
            };
            assert_eq!(nodes.as_slice(), expected.as_slice());
        }
        let jobs = (0..threads)
            .map(|_| {
                let source = Arc::clone(&source);
                let expected = Arc::clone(&expected);
                let query = Arc::clone(&query);
                let context = context.clone();
                move |rounds| {
                    for _ in 0..rounds {
                        let Value::Nodes(nodes) = query
                            .evaluate_with(source.root().as_node(), &context)
                            .unwrap()
                        else {
                            panic!("shared XPath must select nodes");
                        };
                        assert_eq!(nodes.as_slice(), expected.as_slice());
                    }
                    rounds
                }
            })
            .collect();
        Self::start(jobs)
    }

    pub(crate) fn xslt(threads: usize, alternating: bool) -> Self {
        let (source, expected) = resumable_inputs::records_and_expected(RECORDS, true);
        let source =
            Arc::new(ReadOnlyDocument::parse(StringEventReader::from_str(&source)).unwrap());
        let expected = Arc::new(expected);
        let sheet = Arc::new(resumable_inputs::stylesheet(
            "concat('v', string(h:double(number(@id))), ';')",
        ));
        let jobs = (0..threads)
            .map(|_| {
                let source = Arc::clone(&source);
                let expected = Arc::clone(&expected);
                let sheet = Arc::clone(&sheet);
                let memory = GlobalPool::new();
                let hosts = [
                    resumable_inputs::CountingHost::new(0, false),
                    resumable_inputs::CountingHost::new(1, true),
                ];
                assert_ne!(hosts[0].declarations().len(), hosts[1].declarations().len());
                move |rounds| {
                    for round in 0..rounds {
                        let host = &hosts[if alternating { round % 2 } else { 0 }];
                        host.reset();
                        let options = TransformationOptions::new().with_functions(host);
                        let mut received = 0;
                        for item in sheet.transform_with_options(source.as_ref(), options, &memory)
                        {
                            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                                panic!("unexpected shared stylesheet effect");
                            };
                            chunk.consume_all_slices(|bytes| {
                                let end = received + bytes.len();
                                assert_eq!(bytes, &expected[received..end]);
                                received = end;
                            });
                        }
                        assert_eq!(received, expected.len());
                        assert_eq!(host.calls(), RECORDS);
                    }
                    rounds
                }
            })
            .collect();
        Self::start(jobs)
    }

    fn start<F: FnMut(usize) -> usize + Send + 'static>(jobs: Vec<F>) -> Self {
        assert!(matches!(jobs.len(), 1 | 2 | 4 | 8));
        let start = Arc::new(Barrier::new(jobs.len() + 1));
        let workers = jobs
            .into_iter()
            .map(|mut job| {
                let (commands, receive_command) = mpsc::sync_channel(1);
                let (send_response, responses) = mpsc::sync_channel(1);
                let start = Arc::clone(&start);
                let thread = thread::spawn(move || {
                    while let Some((rounds, profile)) = receive_command
                        .recv()
                        .expect("benchmark controller supplies work or shutdown")
                    {
                        start.wait();
                        let operations = if profile {
                            worker_evaluation(&mut job, rounds)
                        } else {
                            job(rounds)
                        };
                        send_response
                            .send(operations)
                            .expect("benchmark controller receives the result");
                    }
                });
                Worker {
                    commands,
                    responses,
                    thread: Some(thread),
                }
            })
            .collect();
        let input = Self { workers, start };
        assert_eq!(input.run_batch(false), input.operations());
        input
    }

    pub(crate) fn operations(&self) -> usize {
        self.workers.len() * ROUNDS
    }

    pub(crate) fn run(&self) -> usize {
        self.run_batch(true)
    }

    fn run_batch(&self, profile: bool) -> usize {
        for worker in &self.workers {
            worker.commands.send(Some((ROUNDS, profile))).unwrap();
        }
        self.start.wait();
        self.workers
            .iter()
            .map(|worker| worker.responses.recv().unwrap())
            .sum()
    }
}

// Callgrind collection boundaries are per thread, not inherited from the controller.
#[inline(never)]
fn worker_evaluation(job: &mut impl FnMut(usize) -> usize, rounds: usize) -> usize {
    hint::black_box(job(rounds))
}

impl Drop for ThreadInputs {
    fn drop(&mut self) {
        for worker in &self.workers {
            if worker.commands.send(None).is_err() {
                eprintln!("benchmark worker stopped before shutdown");
            }
        }
        for worker in &mut self.workers {
            if let Err(error) = worker.thread.take().unwrap().join() {
                if thread::panicking() {
                    eprintln!("benchmark worker also panicked during shutdown");
                } else {
                    panic::resume_unwind(error);
                }
            }
        }
    }
}
