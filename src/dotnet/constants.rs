pub(crate) const SOURCE_EXT: &str = "cs";
pub(crate) const RESX_EXT: &str = "resx";
pub(crate) const CONFIG_EXT: &str = "config";
pub(crate) const MAX_FILES: usize = 256;
pub(super) const MAX_BYTES: usize = 512 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_LIMIT: usize = 50;
pub const DEFAULT_LIMIT: usize = 20;
pub(super) const MAX_TEXT: usize = 160;
pub(super) const MAX_ENTRIES: usize = 8192;
pub(super) const PARSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
pub(crate) const TOOL: &str = "tokensave_dotnet";
pub(super) const MAX_LOCATIONS: usize = 2;
pub(super) const MAX_PATH_BYTES: usize = 384;
pub(super) const DESIGNER_SUFFIX: &str = ".designer.cs";
pub(super) const MAX_PAGE_BYTES: usize = 12 * 1024;
pub(super) const URL_PREFIXES: [&str; 2] = ["https://", "http://"];
pub(crate) const LANGUAGE_FILTER: &str = "csharp";
pub(super) const LANGUAGE_LABEL: &str = "C#";
pub(super) const MAX_SQL_BYTES: usize = 4096;
pub(super) const MAX_SQL_DEPTH: usize = 24;
pub(super) const MAX_SQL_REFERENCES: usize = 12;
pub(super) const SQL_OPERATIONS: [&str; 8] = [
    "SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "EXEC", "EXECUTE", "CALL",
];
pub(super) const DEFINE_CONSTANTS_PROPERTY: &str = "$(DefineConstants)";
pub(super) const MAX_PREPROCESSOR_DEPTH: usize = 64;
pub(super) const MAX_IMPORT_DEPTH: usize = 16;
/// Maximum supported depth for build-scoped impact.
pub const MAX_BUILD_IMPACT_DEPTH: u8 = 8;
pub(super) const STANDARD_DOTNET_SDK: &str = "Microsoft.NET.Sdk";
pub(super) const DIRECTORY_BUILD_FILES: [&str; 2] =
    ["Directory.Build.props", "Directory.Build.targets"];
pub(super) const SDK_OUTPUT_DIRS: [&str; 2] = ["bin", "obj"];
