use crate::framework::{BrowserToolHandler, ToolDef, ToolMetadata, input_schema, output_schema};
use browseros_core::NativeFeature;
use rmcp::model::ToolAnnotations;

pub mod act;
pub mod browser_profiles;
pub mod browser_target;
mod click_feedback;
pub mod credentials;
pub mod download;
pub mod evaluate_in_page;
pub mod grep;
pub mod history;
pub mod navigate;
mod page_creation;
pub mod payment_cards;
pub mod pdf;
pub mod read;
pub mod read_output;
pub mod run;
pub mod screenshot;
pub mod sensitive;
pub mod tab_groups;
mod target_output_schema;
pub mod upload;
mod viewport;
pub mod wait;
pub mod windows;

#[must_use]
pub fn catalog() -> Vec<ToolDef> {
    vec![
        browser_profiles::definition(),
        browser_target::definition(),
        tab_groups::definition(),
        history::definition(),
        credentials::definition(),
        payment_cards::definition(),
        navigate::definition(),
        act::definition(),
        download::definition(),
        upload::definition(),
        read::definition(),
        grep::definition(),
        screenshot::definition(),
        pdf::definition(),
        wait::definition(),
        windows::definition(),
        evaluate_in_page::definition(),
        run::definition(),
    ]
}

fn read_only_annotations() -> ToolAnnotations {
    ToolAnnotations::new().read_only(true)
}

fn open_world_annotations() -> ToolAnnotations {
    ToolAnnotations::new().open_world(true)
}

fn def<T>(
    name: &'static str,
    description: &'static str,
    annotations: Option<ToolAnnotations>,
    handler: BrowserToolHandler,
) -> ToolDef
where
    T: schemars::JsonSchema + std::any::Any,
{
    ToolDef {
        name,
        description,
        input_schema: input_schema::<T>(),
        output_schema: None,
        annotations,
        metadata: metadata_for_tool(name),
        handler,
    }
}

fn def_with_output<T, O>(
    name: &'static str,
    description: &'static str,
    annotations: Option<ToolAnnotations>,
    handler: BrowserToolHandler,
) -> ToolDef
where
    T: schemars::JsonSchema + std::any::Any,
    O: schemars::JsonSchema + std::any::Any,
{
    ToolDef {
        output_schema: Some(output_schema::<O>()),
        ..def::<T>(name, description, annotations, handler)
    }
}

fn metadata_for_tool(name: &str) -> ToolMetadata {
    ToolMetadata {
        requires: match name {
            "browser_target" | "browser_profiles" => Some(NativeFeature::ProfileTargeting),
            "credentials" => Some(NativeFeature::Credentials),
            "payment_cards" => Some(NativeFeature::PaymentCards),
            _ => None,
        },
        manages_target: matches!(name, "browser_target" | "browser_profiles"),
        accepts_page_arg: matches!(
            name,
            "credentials"
                | "payment_cards"
                | "navigate"
                | "act"
                | "download"
                | "upload"
                | "read"
                | "grep"
                | "screenshot"
                | "pdf"
                | "wait"
                | "evaluate_in_page"
        ),
    }
}
