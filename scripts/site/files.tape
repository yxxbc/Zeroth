# The hero preview: the offline file-change demo — Write, Edit, Bash, receipt.
# Run by scripts/site/previews.sh, which creates the HOME it points at.
Output assets/web/video/files-raw.mp4
Set Shell "bash"
Set FontFamily "Menlo"
Set FontSize 16
Set Width 1440
Set Height 900
Set Padding 0
Set Framerate 30
Set TypingSpeed 8ms
Hide
Type@1ms "bin=$PWD/target/release/zeroth; export HOME=$PWD/.vhs/home-files; cd $HOME/projects/api; export ZEROTH_DUMMY=1; export ZEROTH_IMAGES=0; export ZEROTH_LANG=zh; export ZEROTH_STARTUP_DELAY_MS=400; export ZEROTH_CHUNK_DELAY_MS=18; $bin"
Enter
Show
Sleep 3s
Type "Show me the diff rendering."
Enter
Sleep 24s
