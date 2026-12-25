fn check_cli() {
    assert_eq!(
        parsed.command,
        Some(Command::Check(CheckArgs {
            range: None,
            staged: false,
            since_last: false,
            format: OutputFormat::Human,
            sarif_out: None,
            markdown_out: None,
            fail_on: None,
        }))
    );
}
