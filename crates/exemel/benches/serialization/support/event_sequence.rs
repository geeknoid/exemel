use core::marker::PhantomData;
use exemel::model::XmlEvent;
use exemel::stream::adapters::EventReader;

pub(crate) struct EventSequence<'names, 'input, I> {
    events: I,
    lifetime: PhantomData<XmlEvent<'names, 'input>>,
}

impl<'names, 'input, I: Iterator<Item = XmlEvent<'names, 'input>>>
    EventSequence<'names, 'input, I>
{
    pub(crate) fn new(events: I) -> Self {
        Self {
            events,
            lifetime: PhantomData,
        }
    }
}

impl<'names, 'input: 'names, I: Iterator<Item = XmlEvent<'names, 'input>>> EventReader<'input>
    for EventSequence<'names, 'input, I>
{
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'input>>> {
        self.events.next().map(Ok)
    }
}
