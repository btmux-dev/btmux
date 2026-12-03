//! The wire types are declared in Rust and exported as one frontend module.
//! Run `just protocol` after changing a wire type; `cargo test` detects drift.
use ts_rs::TS;

#[test]
fn generated_protocol_is_current() {
    use crate::{
        config::*,
        session::{
            layout::Layout, manager::*, AgentState, AgentStatus, NotificationLevel, PaneAlert,
            PaneSnapshot, SessionSummary,
        },
        ws::control::*,
    };
    let config = ts_rs::Config::default();
    let declarations = [
        Layout::decl(&config),
        AgentState::decl(&config),
        AgentStatus::decl(&config),
        crate::telemetry::AgentUsage::decl(&config),
        crate::telemetry::UsageBucket::decl(&config),
        crate::telemetry::ModelTelemetry::decl(&config),
        crate::telemetry::AgentTelemetry::decl(&config),
        crate::agent_limits::LimitSeverity::decl(&config),
        crate::agent_limits::AgentLimit::decl(&config),
        crate::agent_limits::AgentLimits::decl(&config),
        crate::agent_models::AgentModel::decl(&config),
        crate::agent_models::AgentModels::decl(&config),
        NotificationLevel::decl(&config),
        PaneAlert::decl(&config),
        crate::pane_git::PaneGit::decl(&config),
        crate::forge::status::PrState::decl(&config),
        crate::forge::status::Review::decl(&config),
        crate::forge::status::PullRequest::decl(&config),
        crate::forge::status::CheckState::decl(&config),
        crate::forge::status::Checks::decl(&config),
        crate::forge::status::ForgeStatus::decl(&config),
        crate::forge::Forge::decl(&config),
        crate::session::PaneEditor::decl(&config),
        crate::session::EditorViewOp::decl(&config),
        PaneSnapshot::decl(&config),
        WindowSnapshot::decl(&config),
        crate::multipass::GuestShell::decl(&config),
        crate::session::Runtime::decl(&config),
        crate::multipass::InstanceStatus::decl(&config),
        crate::multipass::HealthLevel::decl(&config),
        crate::multipass::SandboxHealth::decl(&config),
        SessionSnapshot::decl(&config),
        SessionSummary::decl(&config),
        SessionSort::decl(&config),
        WindowSort::decl(&config),
        Editor::decl(&config),
        KeyOverlayMode::decl(&config),
        KeyOverlayPosition::decl(&config),
        Appearance::decl(&config),
        ColorMode::decl(&config),
        LogConfig::decl(&config),
        NotificationConfig::decl(&config),
        Bind::decl(&config),
        crate::config::vim_keys::VimMode::decl(&config),
        VimBind::decl(&config),
        VimGroup::decl(&config),
        PopupBinding::decl(&config),
        Command::decl(&config),
        FontEntry::decl(&config),
        crate::shell::ShellOption::decl(&config),
        Theme::decl(&config),
        BaseTheme::decl(&config),
        TerminalOptions::decl(&config),
        ShaderValue::decl(&config),
        ShaderBlendMode::decl(&config),
        ShaderLayer::decl(&config),
        ShaderLayers::decl(&config),
        ClientConfig::decl(&config),
        crate::server::ServerInfo::decl(&config),
        crate::vscode::VscodeStatus::decl(&config),
        crate::server::EditorsStatus::decl(&config),
        crate::native_editor::buffer::Update::decl(&config),
        crate::native_editor::buffer::LineEnding::decl(&config),
        crate::native_editor::buffer::DiskStatus::decl(&config),
        crate::native_editor::Resume::decl(&config),
        crate::native_editor::BufferInfo::decl(&config),
        crate::native_editor::BufferSummary::decl(&config),
        crate::native_editor::git::Blame::decl(&config),
        crate::native_editor::lsp::ServerState::decl(&config),
        crate::native_editor::lsp::LspProgress::decl(&config),
        crate::native_editor::lsp::LspServerStatus::decl(&config),
        crate::native_editor::EditorClientMessage::decl(&config),
        crate::native_editor::EditorServerMessage::decl(&config),
        crate::browser::BrowserClientMessage::decl(&config),
        crate::browser::BrowserServerMessage::decl(&config),
        crate::update_check::UpdateStatus::decl(&config),
        crate::system_info::SystemInfo::decl(&config),
        crate::system_info::CpuInfo::decl(&config),
        crate::system_info::Usage::decl(&config),
        crate::system_info::DiskInfo::decl(&config),
        crate::system_info::Address::decl(&config),
        crate::health::HealthReport::decl(&config),
        crate::health::HealthGroup::decl(&config),
        crate::health::HealthCheck::decl(&config),
        crate::health::HealthStatus::decl(&config),
        crate::health::HealthEvent::decl(&config),
        crate::health::HealthGroupPlan::decl(&config),
        crate::tailscale::TailscaleStatus::decl(&config),
        crate::connect::status::ConnectStatus::decl(&config),
        crate::connect::status::TunnelState::decl(&config),
        crate::connect::status::CertificateInfo::decl(&config),
        crate::connect::status::AcmeStatus::decl(&config),
        crate::connect::passkeys::PasskeySummary::decl(&config),
        crate::widget::PickItem::decl(&config),
        crate::widget::WidgetRequest::decl(&config),
        crate::widget::WidgetAnswer::decl(&config),
        crate::widget::WidgetKind::decl(&config),
        crate::widget::WidgetSummary::decl(&config),
        crate::popup::PopupSummary::decl(&config),
        crate::wallpaper::WallpaperCheck::decl(&config),
        crate::config::ConfigPreview::decl(&config),
        crate::tasks::AgentCli::decl(&config),
        crate::tasks::AgentSpec::decl(&config),
        crate::tasks::Fixer::decl(&config),
        crate::tasks::ReviewStage::decl(&config),
        crate::tasks::Reviser::decl(&config),
        crate::tasks::PlanReview::decl(&config),
        crate::tasks::PlanStage::decl(&config),
        crate::tasks::MergeMode::decl(&config),
        crate::tasks::Questions::decl(&config),
        crate::tasks::TaskSpec::decl(&config),
        crate::tasks::profiles::TaskProfile::decl(&config),
        crate::tasks::Phase::decl(&config),
        crate::tasks::StepKind::decl(&config),
        crate::tasks::ReportKind::decl(&config),
        crate::tasks::Report::decl(&config),
        crate::tasks::Step::decl(&config),
        crate::tasks::ModelWindow::decl(&config),
        crate::tasks::AttentionReason::decl(&config),
        crate::tasks::Attention::decl(&config),
        crate::tasks::PrStatus::decl(&config),
        crate::tasks::ChecksStatus::decl(&config),
        crate::tasks::FailedCheck::decl(&config),
        crate::tasks::TaskPr::decl(&config),
        crate::tasks::ChecksState::decl(&config),
        crate::tasks::ChecksRound::decl(&config),
        crate::tasks::Task::decl(&config),
        crate::tasks::TaskAction::decl(&config),
        ConfigUpdate::decl(&config),
        ClientMessage::decl(&config),
        ServerMessage::decl(&config),
        FileBrowserMode::decl(&config),
        crate::ws::processes::PortInfo::decl(&config),
    ];
    let mut output = String::from("// Generated by `just protocol`. Do not edit by hand.\n\n");
    for declaration in declarations {
        let declaration = declaration
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        output.push_str(&format!("// prettier-ignore\nexport {declaration}\n\n"));
    }
    output.push_str(&format!(
        "export const MAX_WALLPAPER_SHADER_LAYERS = {MAX_WALLPAPER_SHADER_LAYERS};\n\n"
    ));
    output.pop(); // exactly one trailing newline, matching prettier
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/generated/protocol.ts");
    if std::env::var_os("BTMUX_UPDATE_PROTOCOL").is_some() {
        std::fs::write(&path, &output).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap_or_default(),
        output,
        "Run just protocol to regenerate the frontend contract"
    );
}
