use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Debug;

use crate::Result;
use crate::dom::NodeHandle;
use crate::stream::adapters::EventReader;

use super::IncludeSelection;
use super::include_details::IncludeDetails;

pub(in crate::dom) trait InclusionEngine: Debug + Send {
    type Output;

    fn into_output(self) -> Result<Self::Output>;
    fn set_base_uri(&mut self, uri: String) -> Result<()>;
    fn set_resource_uri(&mut self, id: NodeHandle, uri: String) -> Result<()>;
    fn next_request(&mut self) -> Result<Option<(IncludeDetails, bool)>>;
    fn selection(&self, id: NodeHandle) -> Option<IncludeSelection<'_>>;
    fn supply_selection(&mut self, id: NodeHandle, nodes: Option<Vec<NodeHandle>>) -> Result<()>;
    fn supply_xml_events<'e, R: EventReader<'e> + ?Sized>(
        &mut self,
        id: NodeHandle,
        reader: &mut R,
    ) -> Result<()>;
    fn supply_xml_str(&mut self, id: NodeHandle, xml: &str) -> Result<()>;
    fn start_xml(&mut self, id: NodeHandle) -> Result<()>;
    fn push_xml(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()>;
    fn supply_text(&mut self, id: NodeHandle, text: &str) -> Result<()>;
    fn start_text(&mut self, id: NodeHandle) -> Result<()>;
    fn push_text(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()>;
    fn fail_include(&mut self, id: NodeHandle) -> Result<()>;
}
