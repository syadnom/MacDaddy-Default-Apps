#!/bin/sh
# Uses the built app like a person would: finds .txt, picks Xcode from the menu,
# confirms if macOS asks, and checks what macOS recorded. This CHANGES the
# default app for .txt, so it is meant for CI. Needs dist/ from build-app.sh and
# permission to control the UI.
set -eu
cd "$(dirname "$0")/.."
[ -n "${CI:-}" ] || { echo "This changes the default app for .txt. Set CI=1 to run it anyway."; exit 1; }

# Skip the first-launch question about folder access, and news of an update.
defaults write io.github.syadnom.macdaddy-defaultapps folderAccess later
defaults write io.github.syadnom.macdaddy-defaultapps updateChecks off
open "dist/MacDaddy Default Apps.app"
osascript <<'EOF'
on answerDialog()
	tell application "System Events"
		repeat with agent in {"CoreServicesUIAgent", "UserNotificationCenter", "Finder"}
			if exists process agent then
				repeat with w in (get windows of process agent)
					set names to {}
					repeat with b in (get buttons of w)
						set end of names to name of b as text
					end repeat
					set AppleScript's text item delimiters to ", "
					log agent & " asks: " & ((value of static texts of w) as text) & " [" & (names as text) & "]"
					repeat with b in (get buttons of w)
						if (name of b as text) starts with "Use" then
							click b
							return true
						end if
					end repeat
				end repeat
			end if
		end repeat
	end tell
	return false
end answerDialog

with timeout of 90 seconds
	-- Build machines can be slow to show the window and fill the list.
	tell application "System Events"
		repeat 60 times
			if exists window 1 of process "MacDaddy Default Apps" then exit repeat
			delay 1
		end repeat
		if not (exists window 1 of process "MacDaddy Default Apps") then error "The window did not open"
	end tell
	delay 12
	tell application "System Events" to tell process "MacDaddy Default Apps"
		set frontmost to true
		keystroke "f" using command down
		delay 1
		keystroke "txt"
		delay 2
		set picker to pop up button 1 of UI element 3 of row 1 of table 1 of scroll area 2 of splitter group 1 of window 1
		set oldApp to value of picker
		ignoring application responses
			perform action "AXPress" of picker
		end ignoring
		delay 3
		click (first menu item of menu 1 of picker whose name starts with "Xcode")
		repeat 10 times
			delay 2
			if name of window 1 contains "now opens" then exit repeat
			my answerDialog()
		end repeat
		log "Was " & oldApp & ". Window: " & (name of window 1)
		if name of window 1 does not contain "now opens" then error "The change did not finish"
	end tell
end timeout
EOF
cargo test --locked --test macos txt_opens_in_xcode -- --ignored --exact
