#!/bin/sh
# Prints every window on screen with its text and buttons, to see in a CI log
# what macOS is asking.
osascript <<'EOF'
tell application "System Events"
	repeat with p in (every process whose (count of windows) > 0)
		repeat with w in windows of p
			set out to "[" & (name of p) & "] "
			try
				repeat with e in entire contents of w
					try
						if class of e is in {static text, button} then set out to out & (class of e as text) & ":" & (value of e as text) & "/" & (name of e as text) & " | "
					end try
				end repeat
			end try
			log out
		end repeat
	end repeat
end tell
EOF
