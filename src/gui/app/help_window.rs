//! Help and support window, independent of the toolbar layout.

const GUIDE: &str = "https://mod.io/g/drg/r/mint-installation-usage-guide-mintfixed";
const PDRG: &str = "https://discord.gg/GMJGEpqwYE";
const BUG_REPORT: &str = "https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BBug%5D%20";
const FEATURE_REQUEST: &str =
    "https://github.com/Wasserkleber/mintfixed/issues/new?title=%5BFeature%5D%20";
const GITHUB: &str = "https://github.com/Wasserkleber/mintfixed";
const CREDITS: &str = "https://github.com/Wasserkleber/mintfixed/blob/master/README.md#credits";

fn open_id() -> egui::Id {
    egui::Id::new("mintfixed_help_window_open")
}

pub(super) fn toolbar_button(ui: &mut egui::Ui) {
    if ui
        .add(crate::gui::mint_text_button("Help"))
        .on_hover_text("Help & Support")
        .clicked()
    {
        ui.ctx().data_mut(|data| data.insert_temp(open_id(), true));
    }
}

pub(super) fn show(ctx: &egui::Context) {
    let mut open = ctx.data(|data| data.get_temp::<bool>(open_id()).unwrap_or(false));
    if !open {
        return;
    }

    let screen = ctx.screen_rect();
    let width = (screen.width() - 52.0).clamp(120.0, 400.0);
    let height = (screen.height() - 88.0).max(60.0);
    let frame = egui::Frame::window(&ctx.style())
        .inner_margin(egui::Margin::symmetric(6, 5))
        .corner_radius(egui::CornerRadius::same(8));
    egui::Window::new("Help & Support")
        .id(egui::Id::new("mintfixed_help_window"))
        .auto_sized()
        .default_width(width)
        .min_width(width)
        .max_width(width)
        .default_pos(screen.center() - egui::vec2(width / 2.0 + 6.0, height.min(390.0) / 2.0))
        .frame(frame)
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .movable(true)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            let colors = HelpColors::new(ui);
            let header_top = ui.cursor().top();
            if help_header(ui, colors) {
                open = false;
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            let header_height = ui.cursor().top() - header_top;
            // Keep the scrollbar outside the action rows, including on hover.
            let scroll = &mut ui.spacing_mut().scroll;
            scroll.floating = false;
            scroll.bar_width = 6.0;
            scroll.bar_inner_margin = 4.0;
            egui::ScrollArea::vertical()
                .max_height((height - header_height).max(32.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    section(ui, "RESOURCES", false);
                    link_row(
                        ui,
                        Icon::Book,
                        "Mintfixed installation guide",
                        "Learn how to download and set up Mintfixed.",
                        GUIDE,
                    );
                    link_row(
                        ui,
                        Icon::Rocket,
                        "Mintfixed usage guide",
                        "Learn how to manage profiles and install mods.",
                        GUIDE,
                    );

                    section(ui, "SUPPORT", true);
                    link_row(
                        ui,
                        Icon::Messages,
                        "PDRG Discord community",
                        "Get help on the PDRG Discord server.",
                        PDRG,
                    );
                    discord_contacts(ui);
                    if action_row(
                        ui,
                        Icon::Diagnostics,
                        "Logs & diagnostics",
                        "Open or copy paths to logs and diagnostic files.",
                        Icon::Chevron,
                    ) {
                        crate::gui::settings::windows::request_logs_diagnostics(ui.ctx());
                        open = false;
                    }
                    link_row(
                        ui,
                        Icon::Bug,
                        "Report a bug / issue",
                        "Report problems or unexpected behavior on GitHub.",
                        BUG_REPORT,
                    );
                    link_row(
                        ui,
                        Icon::Bulb,
                        "Request a feature",
                        "Suggest new features or improvements on GitHub.",
                        FEATURE_REQUEST,
                    );

                    section(ui, "ABOUT", true);
                    link_row(
                        ui,
                        Icon::Github,
                        "GitHub repository",
                        "View the source code and follow development.",
                        GITHUB,
                    );
                    link_row(
                        ui,
                        Icon::Users,
                        "Credits & contributors",
                        "See the projects and contributors behind Mintfixed.",
                        CREDITS,
                    );
                });
        });
    ctx.data_mut(|data| data.insert_temp(open_id(), open));
}

fn help_header(ui: &mut egui::Ui, colors: HelpColors) -> bool {
    let width = ui.available_width().max(1.0);
    let text_width = (width - 34.0).max(1.0);
    let title = egui::WidgetText::from(
        egui::RichText::new("Help & Support")
            .size(16.0)
            .strong()
            .color(colors.title),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        text_width,
        egui::TextStyle::Body,
    );
    let subtitle = ui.painter().layout(
        "Mintfixed resources".to_owned(),
        egui::FontId::proportional(12.0),
        colors.secondary,
        text_width,
    );
    let text_height = title.size().y + 1.0 + subtitle.size().y;
    let height = (text_height + 2.0).max(30.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let x = rect.left() + 4.0;
    let y = rect.center().y - text_height / 2.0;
    let title_height = title.size().y;
    ui.painter().galley(egui::pos2(x, y), title, colors.title);
    ui.painter().galley(
        egui::pos2(x, y + title_height + 1.0),
        subtitle,
        colors.secondary,
    );
    let close_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 13.0, rect.center().y),
        egui::vec2(26.0, 26.0),
    );
    ui.put(
        close_rect,
        egui::Button::new(egui::RichText::new("×").size(21.0).color(colors.secondary)).frame(false),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .on_hover_text("Close Help & Support")
    .clicked()
}

#[derive(Clone, Copy)]
struct HelpColors {
    title: egui::Color32,
    secondary: egui::Color32,
    icon: egui::Color32,
    accent: egui::Color32,
    hover: egui::Color32,
}

impl HelpColors {
    fn new(ui: &egui::Ui) -> Self {
        let rgb = egui::Color32::from_rgb;
        let gray = egui::Color32::from_gray;
        if ui.visuals().dark_mode {
            Self {
                title: gray(235),
                secondary: gray(164),
                icon: gray(185),
                accent: rgb(151, 180, 207),
                hover: gray(43),
            }
        } else {
            Self {
                title: gray(30),
                secondary: gray(92),
                icon: gray(78),
                accent: rgb(56, 96, 137),
                hover: gray(229),
            }
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, divider: bool) {
    if divider {
        ui.add_space(3.0);
        ui.separator();
        ui.add_space(3.0);
    }
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(title)
                .size(11.5)
                .strong()
                .color(HelpColors::new(ui).accent),
        );
    });
    ui.add_space(1.0);
}

fn link_row(ui: &mut egui::Ui, icon: Icon, title: &str, description: &str, url: &str) {
    if action_row(ui, icon, title, description, Icon::External) {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

fn action_row(
    ui: &mut egui::Ui,
    icon: Icon,
    title: &str,
    description: &str,
    trailing: Icon,
) -> bool {
    const LEFT: f32 = 32.0;
    const RIGHT: f32 = 24.0;
    const PAD: f32 = 3.0;
    let width = ui.available_width().max(1.0);
    let text_width = (width - LEFT - RIGHT).max(1.0);
    let colors = HelpColors::new(ui);
    let title = ui.painter().layout(
        title.to_owned(),
        egui::FontId::proportional(15.0),
        colors.title,
        text_width,
    );
    let description = ui.painter().layout(
        description.to_owned(),
        egui::FontId::proportional(12.0),
        colors.secondary,
        text_width,
    );
    let height = (title.size().y + description.size().y + 1.0 + PAD * 2.0).max(34.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), colors.hover);
    }
    if ui.is_rect_visible(rect) {
        let top = rect.top() + PAD;
        let x = rect.left() + LEFT;
        let title_height = title.size().y;
        paint_icon(
            ui,
            icon,
            egui::pos2(rect.left() + 15.0, top + title_height / 2.0),
            18.0,
            colors.icon,
        );
        ui.painter().galley(egui::pos2(x, top), title, colors.title);
        ui.painter().galley(
            egui::pos2(x, top + title_height + 1.0),
            description,
            colors.secondary,
        );
        paint_icon(
            ui,
            trailing,
            egui::pos2(rect.right() - 10.0, rect.center().y),
            12.0,
            colors.secondary,
        );
    }
    response.clicked()
}

fn discord_contacts(ui: &mut egui::Ui) {
    let colors = HelpColors::new(ui);
    ui.horizontal(|ui| {
        ui.add_space(32.0);
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new("Alternatively, DM us directly on Discord:")
                    .size(12.0)
                    .color(colors.secondary),
            );
            ui.horizontal_wrapped(|ui| {
                for username in ["Wasserkleber", "math.h"] {
                    let icon = egui::Image::new(egui::include_image!(
                        "../../../assets/icons/help/copy.svg"
                    ))
                    .fit_to_exact_size(egui::vec2(12.0, 12.0))
                    .tint(colors.icon);
                    let label = egui::RichText::new(username).size(12.0).color(colors.title);
                    if ui
                        .add(
                            egui::Button::image_and_text(icon, label)
                                .corner_radius(egui::CornerRadius::same(4)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Copy Discord username")
                        .clicked()
                    {
                        ui.ctx().copy_text(username.to_owned());
                    }
                }
            });
        });
    });
    ui.add_space(1.0);
}

#[derive(Clone, Copy)]
enum Icon {
    Book,
    Rocket,
    Messages,
    Bug,
    Bulb,
    Github,
    Users,
    Diagnostics,
    Chevron,
    External,
}

fn paint_icon(ui: &egui::Ui, icon: Icon, center: egui::Pos2, size: f32, color: egui::Color32) {
    let source = match icon {
        Icon::Book => egui::include_image!("../../../assets/icons/help/book.svg"),
        Icon::Rocket => egui::include_image!("../../../assets/icons/help/rocket.svg"),
        Icon::Messages => egui::include_image!("../../../assets/icons/help/messages.svg"),
        Icon::Bug => egui::include_image!("../../../assets/icons/help/bug.svg"),
        Icon::Bulb => egui::include_image!("../../../assets/icons/help/bulb.svg"),
        Icon::Github => egui::include_image!("../../../assets/icons/help/github.svg"),
        Icon::Users => egui::include_image!("../../../assets/icons/help/users.svg"),
        Icon::Diagnostics => egui::include_image!("../../../assets/icons/help/diagnostics.svg"),
        Icon::Chevron => egui::include_image!("../../../assets/icons/help/chevron.svg"),
        Icon::External => egui::include_image!("../../../assets/icons/help/external.svg"),
    };
    egui::Image::new(source).tint(color).paint_at(
        ui,
        egui::Rect::from_center_size(center, egui::vec2(size, size)),
    );
}
