//! What Settings says under an *Unencrypted connections* switch.

/// The detail line under a Settings *Unencrypted connections* switch (the row's title is the
/// server's name): what the switch MEANS first, whichever way it stands, then — only while a grant
/// carries the server — that it is connected without encryption now.
pub(crate) fn settings_detail(on: bool, connected: bool) -> &'static str {
    match (on, connected) {
        (false, _) => nj_platform::i18n::msg::settings_plaintext_denied(),
        (true, true) => nj_platform::i18n::msg::settings_plaintext_connected(),
        (true, false) => nj_platform::i18n::msg::settings_plaintext_allowed(),
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::decision_alert::BUTTON_W;
    use crate::ui::theme;
    use crate::ui::widgets::Button;

    /// **Every answer fits its pill, in every shipped language.** The pill is `BUTTON_W` wide
    /// whatever it says and `Button` centres its label without clipping, so a long translation
    /// spills past both ends — Belarusian *Даслаць справаздачу* ran out of the sign-in report
    /// question's panel. Measured with the device's whole-pixel advances.
    ///
    /// (Moved from `ui::decision_alert`'s tests: the UI library cannot name the application's strings.)
    #[test]
    fn every_answer_fits_its_pill_in_every_language() {
        use nj_base::fontcov::advances::ShippedMeasure;
        use crate::ui::fit::HEADROOM;
        use nj_platform::i18n::{language_on_this_thread_for_test, msg};
        let mut out = Vec::new();
        for language in nj_platform::i18n::SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            let answers = [
                msg::settings_cancel_c(),
                msg::settings_delete_c(),
                msg::settings_plaintext_not_now_c(),
                msg::settings_playback_enable_force_c(),
                msg::widgets_repair_action_c(),
                msg::settings_language_restart_later_c(),
                msg::settings_language_restart_now_c(),
            ];
            for label in answers {
                let w = Button::pill_w_measured(label, theme::size::BODY, false, false, &ShippedMeasure);
                if w > BUTTON_W * HEADROOM {
                    out.push(format!("{}: {label:?} needs {w:.0}px of a {BUTTON_W}px pill", language.tag()));
                }
            }
        }
        assert!(out.is_empty(), "answers wider than their pill:\n  {}", out.join("\n  "));
    }
}
