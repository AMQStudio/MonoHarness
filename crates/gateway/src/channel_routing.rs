//! Re-export of the shared channel routing, envelope, exchange, and speak-level helpers
//! defined in `monoharness_reason::channel_routing` (used identically by `gateway` and `lab`).

pub use monoharness_reason::channel_routing::{
    AboutTask, ChannelExchangeState, ChannelLevel, DirectorOutput, ExchangeAction,
    ExchangeProgressVerdict, ExplicitTo, GROUP_WEIGH_HEADER, GROUP_WEIGH_HEADER_VALUE,
    GroupAnswer, GroupQuestion, GroupRole, GroupVerdict, MessageMetaMap, ReplyRef, RouteInfo,
    RouteWhy, RoutingMember, build_director_request, build_exchange_progress_request,
    build_group_request, clip_director_instructions, director_fallback, ends_with_question,
    exchange_cost_cap_usd, match_called_members,
    members_called_by_assistant, names_need_reading, parse_director_output,
    parse_exchange_progress, parse_group_output, route_deterministic,
};
