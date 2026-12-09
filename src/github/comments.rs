use anyhow::Result;

use crate::github::client::GitHubClient;
use crate::github::types::{CreateReviewRequest, IssueComment, PullRequestReview, ReviewComment};

pub async fn create_review(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
    request: &CreateReviewRequest,
) -> Result<()> {
    client.create_review(owner, repo, number, request).await
}

pub async fn create_issue_comment(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
    body: &str,
) -> Result<IssueComment> {
    client.create_issue_comment(owner, repo, number, body).await
}

pub async fn update_issue_comment(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    comment_id: u64,
    body: &str,
) -> Result<IssueComment> {
    client
        .update_issue_comment(owner, repo, comment_id, body)
        .await
}

pub async fn get_existing_reviews(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
) -> Result<Vec<PullRequestReview>> {
    client.get_existing_reviews(owner, repo, number).await
}

pub async fn get_review_comments(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
    since: Option<&str>,
) -> Result<Vec<ReviewComment>> {
    client.get_review_comments(owner, repo, number, since).await
}

pub async fn get_issue_comments(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
) -> Result<Vec<IssueComment>> {
    client.get_issue_comments(owner, repo, number).await
}

pub async fn reply_to_review_comment(
    client: &GitHubClient,
    owner: &str,
    repo: &str,
    number: u64,
    comment_id: u64,
    body: &str,
) -> Result<()> {
    let body = with_reply_marker(body);
    client
        .reply_to_review_comment(owner, repo, number, comment_id, &body)
        .await
}

/// `body` ending with the hidden reply marker, added once.
pub fn with_reply_marker(body: &str) -> String {
    use crate::review::policy::THREAD_REPLY_MARKER;
    if body.contains(THREAD_REPLY_MARKER) {
        return body.to_string();
    }
    format!("{}\n\n{THREAD_REPLY_MARKER}", body.trim_end())
}

#[cfg(test)]
mod reply_marker_tests {
    use super::with_reply_marker;
    use crate::review::policy::THREAD_REPLY_MARKER;

    #[test]
    fn a_reply_gets_the_marker_once() {
        let once = with_reply_marker("Fixed in abc.\n");
        assert_eq!(once, format!("Fixed in abc.\n\n{THREAD_REPLY_MARKER}"));
        assert_eq!(with_reply_marker(&once), once);
    }
}
