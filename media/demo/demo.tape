# Render with scripts/dev/gen-demo.py on Linux with zsync, Go, and access to GitHub.
Output demo.mp4
Require upstream

Set Shell "bash"
Set Theme "Catppuccin Mocha"
Set Width 1440
Set Height 864
Set FontSize 22
Set Padding 24
Set Margin 24
Set MarginFill "#101321"
Set BorderRadius 12
Set WindowBar Colorful
Set Framerate 60
Set TypingSpeed 30ms

Hide
Type@1ms "unset PROMPT_COMMAND; PS1='demo$ '; clear"
Enter
Wait+Line /demo\$\s*$/
Show

Type "upstream find github cli"
Sleep 500ms
Enter
Wait+Line@60s /Enter:select/
Sleep 1700ms
Enter
Wait+Line@60s /Proceed with installation/
Sleep 850ms
Type "y"
Enter
Wait+Line@120s /demo\$\s*$/
Sleep 1700ms

Type "clear"
Sleep 250ms
Enter
Sleep 400ms

Type "upstream upgrade --check"
Sleep 400ms
Enter
Wait+Line@60s /demo\$\s*$/
Sleep 1900ms

Type "upstream upgrade --cached"
Sleep 400ms
Enter
Wait+Line@60s /Proceed with installation/
Sleep 850ms
Type "y"
Enter
Wait+Line@300s /demo\$\s*$/
Sleep 1700ms

Type "clear"
Sleep 250ms
Enter
Sleep 400ms

Type "upstream list"
Sleep 400ms
Enter
Wait+Line@60s /demo\$\s*$/
Sleep 3s
