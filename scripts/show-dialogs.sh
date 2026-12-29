#!/bin/sh
# Prints every window on screen with its text and buttons, to see in a CI log
# what macOS is asking.
osascript <<'EOF'
tell application "System Events"
	repeat with p in (get every process)
		try
			repeat with w in (get windows of p)
				set out to "[" & (name of p) & "] " & (role of w) & "/" & (subrole of w) & " "
				repeat with e in (get entire contents of w)
					try
						set r to role of e
						if r is "AXStaticText" then set out to out & "text: " & (value of e) & " | "
						if r is "AXButton" then set out to out & "button: " & (name of e) & " | "
					end try
				end repeat
				log out
			end repeat
		end try
	end repeat
end tell
EOF
