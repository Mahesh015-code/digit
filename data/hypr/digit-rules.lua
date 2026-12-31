-- Window and layer rules digit needs. Written by digit.
-- The desktop icons' surface is remapped to take keyboard focus; a fade would dim every icon.
-- The desktop clock hides while the lock screen's settles onto it (digit-unlock), and the two
-- swap with the same picture; a fade would dim the clock. The overview and Spotlight have their
-- own way in.
hl.layer_rule({ name = "digit-no-anim", match = { namespace = "^(digit|digit-wallpapers|digit-desktop|digit-desktop-icons|digit-unlock|digit-overview|digit-launcher|digit-genie)$" }, no_anim = true })
-- Windows left out of screen sharing carry this tag: from the menu bar, its shortcut or
-- Settings > Window rules.
hl.window_rule({ name = "digit-hidden", match = { tag = "digit-hidden" }, no_screen_share = true })
-- While a picture of a window pours into the dock or out of it, the window itself waits unseen.
hl.window_rule({ name = "digit-still", match = { tag = "digit-still" }, no_anim = true })
hl.window_rule({ name = "digit-unseen", match = { tag = "digit-unseen" }, opacity = "0 override 0 override 0 override" })
hl.window_rule({ name = "digit-kitty-no-maximize", match = { class = "^kitty$" }, suppress_event = "maximize" })
