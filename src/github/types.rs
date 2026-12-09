use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub login: String,
    /// GitHub account type: "User", "Bot", or "Organization".
    #[serde(rename = "type", default)]
    pub account_type: Option<String>,
}

impl User {
    pub fn is_bot(&self) -> bool {
        self.account_type.as_deref() == Some("Bot")
    }
}

#[allow(dead_code)] // mirrors the external schema; not every field is read
#[derive(Debug, Clone, Deserialize)]
pub struct RepoRef {
    pub full_name: String,
    #[serde(default)]
    pub fork: bool,
    pub owner: User,
    #[serde(default)]
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestHead {
    pub sha: String,
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub repo: Option<RepoRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestBase {
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub repo: RepoRef,
}

#[allow(dead_code)] // mirrors the external schema; not every field is read
#[derive(Debug, Clone, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default = "default_pr_state")]
    pub state: String,
    pub user: User,
    pub head: PullRequestHead,
    pub base: PullRequestBase,
    pub html_url: Option<String>,
    pub updated_at: Option<String>,
    pub closed_at: Option<String>,
    pub merged_at: Option<String>,
    /// GitHub's native stacked-PR membership (`gh stack`). `None` for PRs
    /// that are not in a native stack, and on older GitHub versions.
    #[serde(default)]
    pub stack: Option<PullRequestStack>,
}

/// The `stack` object GitHub adds to a PR that belongs to a native stack.
/// `position` 1 is the bottom PR, which targets the trunk.
#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestStack {
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub size: Option<u32>,
    #[serde(default)]
    pub position: Option<u32>,
    #[serde(default)]
    pub base: Option<PullRequestStackBase>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestStackBase {
    #[serde(rename = "ref", default)]
    pub ref_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestReview {
    pub id: u64,
    pub body: Option<String>,
    pub user: User,
    pub state: Option<String>,
    pub commit_id: Option<String>,
    pub submitted_at: Option<String>,
}

/// One commit status as GitHub reports it for a commit.
#[derive(Debug, Clone, Deserialize)]
pub struct CommitStatus {
    pub context: String,
    pub state: String,
    pub description: Option<String>,
    pub created_at: String,
}

/// The latest status of each context on a commit, read at `server_time` by
/// GitHub's clock.
#[derive(Debug, Clone)]
pub struct CommitStatuses {
    pub statuses: Vec<CommitStatus>,
    pub server_time: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewComment {
    pub id: u64,
    pub body: String,
    pub path: String,
    /// `None` once a push changed the lines under the comment (an outdated
    /// thread); `original_line` still has where it was posted.
    pub line: Option<u32>,
    #[serde(default)]
    pub original_line: Option<u32>,
    pub user: User,
    pub in_reply_to_id: Option<u64>,
    /// The review this comment was posted in. A thread reply gets a review of
    /// its own, with no body.
    #[serde(default)]
    pub pull_request_review_id: Option<u64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueComment {
    pub id: u64,
    pub body: String,
    pub user: User,
    #[serde(default)]
    pub author_association: Option<String>,
    pub created_at: String,
    /// Changes when the comment is edited, such as a durable status comment
    /// that the daemon updates in place.
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl IssueComment {
    pub fn last_changed_at(&self) -> &str {
        self.updated_at.as_deref().unwrap_or(&self.created_at)
    }

    /// True when the daemon posted this comment: it carries a
    /// `<!-- pr-reviewer-... -->` marker AND its author is the bot or the
    /// authenticated account. The marker alone is forgeable, and the login
    /// alone also matches a person who runs the daemon on their own account.
    pub fn is_own_comment(&self, bot_name: &str, authenticated_user: Option<&str>) -> bool {
        self.body.contains("<!-- pr-reviewer-")
            && (self.user.login.eq_ignore_ascii_case(bot_name)
                || authenticated_user
                    .is_some_and(|login| self.user.login.eq_ignore_ascii_case(login)))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateReviewComment {
    pub path: String,
    pub line: u32,
    pub side: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateReviewRequest {
    pub body: String,
    pub event: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<CreateReviewComment>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateIssueCommentRequest {
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateIssueCommentRequest {
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateReplyRequest {
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatePullRequestRequest {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub draft: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatePullRequestResponse {
    pub number: u64,
    pub html_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ContentResponse {
    #[serde(default)]
    pub sha: Option<String>,
    pub content: String,
    pub encoding: String,
}

#[allow(dead_code)] // mirrors the external schema; not every field is read
#[derive(Debug, Clone, Deserialize)]
pub struct PrFile {
    pub filename: String,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub changes: u32,
    pub patch: Option<String>,
    pub previous_filename: Option<String>,
}

/// Fallback state when `state` is absent from the API response.
/// Treating unknown state as "open" is the safest default — finalization
/// logic will simply skip the PR (no-op) rather than incorrectly archiving it.
fn default_pr_state() -> String {
    "open".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitRefObject {
    pub sha: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitRefResponse {
    pub object: GitRefObject,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateRefRequest {
    #[serde(rename = "ref")]
    pub ref_name: String,
    pub sha: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateContentRequest {
    pub message: String,
    pub content: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}
