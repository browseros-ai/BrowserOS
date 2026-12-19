mod activity;
mod query;
mod visual;
mod watch;

pub(crate) use watch::{WatchAccess, WatchTarget};

pub use activity::{RecordToolInput, TabActivityRecord, TabActivityService, ToolEvent};
pub use query::{
    CockpitQuery, LiveActivityState, LiveSessionFilters, LiveSessionProjection,
    LiveStateProjection, LiveTabProjection,
};
pub use visual::{SessionTab, SessionVisualService};
