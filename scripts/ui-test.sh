#!/bin/sh
# Uses the built app like a person would: finds .txt, picks Xcode from the menu,
# and checks that macOS recorded it. This CHANGES the default app for .txt, so it
# is meant for CI. Needs dist/ from build-app.sh and permission to control the UI.
set -eu
cd "$(dirname "$0")/.."
[ -n "${CI:-}" ] || { echo "This changes the default app for .txt. Set CI=1 to run it anyway."; exit 1; }

open "dist/MacDaddy Default Apps.app"
sleep 15
mkdir -p target/screens
(sleep 14; screencapture -x target/screens/ui-during.png) &
osascript <<'EOF'
with timeout of 60 seconds
	tell application "System Events" to tell process "MacDaddy Default Apps"
		set frontmost to true
		keystroke "f" using command down
		delay 1
		keystroke "txt"
		delay 2
		set picker to pop up button 1 of UI element 3 of row 1 of table 1 of scroll area 2 of splitter group 1 of window 1
		set before to value of picker
		ignoring application responses
			perform action "AXPress" of picker
		end ignoring
		delay 3
		click (first menu item of menu 1 of picker whose name starts with "Xcode")
		delay 5
		set picker to pop up button 1 of UI element 3 of row 1 of table 1 of scroll area 2 of splitter group 1 of window 1
		log "Was " & before & ", now " & (value of picker) & ". Window: " & (name of window 1)
		if (value of picker) does not start with "Xcode" then error "The menu shows " & (value of picker)
	end tell
end timeout
EOF
screencapture -x target/screens/ui.png || true
cargo test --locked --test macos txt_opens_in_xcode -- --ignored --exact
