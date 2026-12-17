use serde_json::Value;

const TOOL_DEFINITIONS: &str = include_str!("../../tools.json");

pub fn tool_definitions_with_options(include_web_tools: bool) -> Value {
    let mut defs: Value =
        serde_json::from_str(TOOL_DEFINITIONS).expect("agent tool definitions must be valid JSON");

    // `web_search` is gated on a configured search provider; `web_fetch` is always available.
    if !include_web_tools && let Some(tools) = defs.as_array_mut() {
        tools.retain(|tool| tool["function"]["name"] != "web_search");
    }

    defs
}
