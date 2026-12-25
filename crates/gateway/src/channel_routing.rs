//! Re-export of the shared channel routing, envelope, exchange, and speak-level helpers
//! defined in `monoharness_reason::channel_routing` (used identically by `gateway` and `lab`).

pub use monoharness_reason::channel_routing::{
    AboutTask, ChannelExchangeState, ChannelLevel, DirectorOutput, ExchangeAction,
    ExchangeProgressVerdict, ExplicitTo, MessageMetaMap, ReplyRef, RouteInfo, RouteWhy,
    RoutingMember, SpeakCheckOutput, SpeakKind, build_director_request,
    build_exchange_progress_request, build_speak_check_request, ends_with_question,
    exchange_cost_cap_usd, match_called_members, members_called_by_assistant, names_need_reading,
    parse_director_output, parse_exchange_progress, parse_speak_check_output, route_deterministic,
    should_speak_at_level,
};
