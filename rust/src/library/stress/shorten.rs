//! how a history that fails is made shorter
//!
//! proptest takes each step out of a list once, and never again after it made another step
//! simpler, which leaves steps that no longer matter. This tries every step again until none can
//! go.

use super::step::{Act, Call, Doc, Fault, Moment, Page, Step};
use proptest::strategy::{NewTree, Strategy, ValueTree};
use proptest::test_runner::TestRunner;

/// the histories `S` generates, made shorter as long as they fail
#[derive(Debug)]
pub(super) struct Shortened<S>(pub(super) S);

impl<S: Strategy<Value = Vec<Step>>> Strategy for Shortened<S> {
    type Tree = Shorter;
    type Value = Vec<Step>;

    fn new_tree(&self, runner: &mut TestRunner) -> NewTree<Self> {
        let failing = self.0.new_tree(runner)?.current();
        Ok(Shorter {
            next: Next::first(&failing),
            failing,
            trial: None,
            shortened: false,
        })
    }
}

/// a history that failed, and the shorter one tried in its place
#[derive(Debug)]
pub(super) struct Shorter {
    failing: Vec<Step>,
    trial: Option<Vec<Step>>,
    next: Next,
    /// whether a shorter history failed too since the first one was last tried
    shortened: bool,
}

/// what to try next
#[derive(Debug, Clone, Copy)]
enum Next {
    /// take out `size` steps from `start` on
    Without { size: usize, start: usize },
    /// put the `form`th simpler form of the step `at` in its place
    Simpler { at: usize, form: usize },
}

impl Next {
    const fn first(history: &[Step]) -> Self {
        Self::Without {
            size: if history.len() > 1 {
                history.len() / 2
            } else {
                1
            },
            start: 0,
        }
    }
}

impl Shorter {
    /// try the next history, and return whether there is one
    fn advance(&mut self) -> bool {
        loop {
            match &mut self.next {
                Next::Without { size, start } if *start < self.failing.len() => {
                    let end = self.failing.len().min(*start + *size);
                    let mut trial = self.failing.clone();
                    trial.drain(*start..end);
                    self.trial = Some(trial);
                    return true;
                }
                Next::Without { size: 1, .. } => self.next = Next::Simpler { at: 0, form: 0 },
                Next::Without { size, start } => {
                    *size /= 2;
                    *start = 0;
                }
                Next::Simpler { at, form } => {
                    let Some(step) = self.failing.get(*at) else {
                        if !std::mem::take(&mut self.shortened) {
                            return false;
                        }
                        self.next = Next::first(&self.failing);
                        continue;
                    };
                    if let Some(steps) = simpler(step).into_iter().nth(*form) {
                        let mut trial = self.failing.clone();
                        trial.splice(*at..=*at, steps);
                        self.trial = Some(trial);
                        return true;
                    }
                    *at += 1;
                    *form = 0;
                }
            }
        }
    }
}

impl ValueTree for Shorter {
    type Value = Vec<Step>;

    fn current(&self) -> Vec<Step> {
        self.trial.as_ref().unwrap_or(&self.failing).clone()
    }

    fn simplify(&mut self) -> bool {
        if let Some(failed) = self.trial.take() {
            self.failing = failed;
            self.shortened = true;
            // the step now at the same place has forms of its own
            if let Next::Simpler { form, .. } = &mut self.next {
                *form = 0;
            }
        }
        self.advance()
    }

    fn complicate(&mut self) -> bool {
        if self.trial.take().is_some() {
            match &mut self.next {
                Next::Without { size, start } => *start += *size,
                Next::Simpler { form, .. } => *form += 1,
            }
            self.advance()
        } else {
            false
        }
    }
}

/// the steps that may do as well as `step`, the simplest first
fn simpler(step: &Step) -> Vec<Vec<Step>> {
    match step {
        Step::Act(at, act) => {
            let mut forms: Vec<Vec<Step>> = simpler_act(act)
                .into_iter()
                .map(|act| vec![Step::Act(*at, act)])
                .collect();
            if *at > 0 {
                forms.push(vec![Step::Act(at - 1, act.clone())]);
            }
            forms
        }
        Step::During(at, call, steps) => {
            let during = |steps| vec![Step::During(*at, *call, steps)];
            let mut forms = Vec::new();
            if let Call::SyncUntilSent(_) = call {
                forms.push(vec![Step::During(*at, Call::Sync, steps.clone())]);
            }
            for index in 0..steps.len() {
                let mut fewer = steps.clone();
                let (_, taken) = fewer.remove(index);
                forms.push(during(fewer.clone()));
                forms.push(vec![taken.clone(), Step::During(*at, *call, fewer.clone())]);
                forms.push(vec![Step::During(*at, *call, fewer), taken]);
            }
            for (index, (moment, inner)) in steps.iter().enumerate() {
                let with = |changed: (Moment, Step)| {
                    let mut steps = steps.clone();
                    steps[index] = changed;
                    during(steps)
                };
                if let Moment::Polls(polls) = *moment
                    && polls > 0
                {
                    for fewer in [0, polls / 2, polls - 1] {
                        if fewer < polls {
                            forms.push(with((Moment::Polls(fewer), inner.clone())));
                        }
                    }
                }
                for mut form in simpler(inner) {
                    if form.len() == 1
                        && let Some(step) = form.pop()
                    {
                        forms.push(with((*moment, step)));
                    }
                }
            }
            if *at > 0 {
                forms.push(vec![Step::During(at - 1, *call, steps.clone())]);
            }
            forms
        }
        Step::Fault(Fault::Stale(back), count) if *back > 1 => {
            vec![vec![Step::Fault(Fault::Stale(back - 1), *count)]]
        }
        Step::Fault(fault, count) if *count > 1 => vec![vec![Step::Fault(*fault, count - 1)]],
        Step::Tablet(_) | Step::Fault(..) => Vec::new(),
    }
}

fn simpler_act(act: &Act) -> Vec<Act> {
    let first = |page: Page| Page(page.0, 0);
    match *act {
        Act::Draw(Some(_)) => vec![Act::Draw(None)],
        Act::Erase(Some(_)) => vec![Act::Erase(None)],
        Act::Untag(Some(_)) => vec![Act::Untag(None)],
        Act::Crash(times) if times > 1 => vec![Act::Crash(times - 1)],
        Act::DrawOn(page) if page.1 > 0 => vec![Act::DrawOn(first(page))],
        Act::Write(page) if page.1 > 0 => vec![Act::Write(first(page))],
        Act::AddPage(doc, after) if after > 0 => vec![Act::AddPage(doc, 0)],
        Act::DeletePage(page) if page.1 > 0 => vec![Act::DeletePage(first(page))],
        Act::CopyPage(page, into, after) => {
            let mut forms = Vec::new();
            if after > 0 {
                forms.push(Act::CopyPage(page, into, 0));
            }
            if page.1 > 0 {
                forms.push(Act::CopyPage(first(page), into, after));
            }
            if into == Doc::Listed {
                forms.push(Act::CopyPage(page, Doc::Notebook, after));
            }
            forms
        }
        Act::Tag { page: true } => vec![Act::Tag { page: false }],
        _ => Vec::new(),
    }
}
