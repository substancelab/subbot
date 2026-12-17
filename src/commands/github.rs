use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use tracing::{info, warn};

use super::{Message, escape_html};
use crate::github::{GitHub, Issue, TokenRevoked};

const HELP: &str = "GitHub commands (in a direct message with me):
!github login - link your GitHub account
!github logout - unlink it and forget the token
!github prs - your open pull requests
!github reviews - pull requests waiting for your review
!github me - everything you need to handle: issues and pull requests assigned to you, and unreviewed pull requests waiting for your review";

/// How many results the list commands show.
const LIMIT: u8 = 20;

/// `!github <subcommand>` links the sender's GitHub account through the OAuth
/// device flow and queries GitHub on their behalf.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let Some(github) = message.github.clone() else {
        return message
            .reply("GitHub isn't set up on this bot (GITHUB_CLIENT_ID is missing).")
            .await;
    };

    // The login code and the results (private repos, issue titles) are only
    // meant for the sender, so don't post them where others can read along.
    if !message.is_private() {
        return message
            .reply("GitHub commands only work in a direct message with me.")
            .await;
    }

    let subcommand = message.arguments("!github").split_whitespace().next().unwrap_or("");
    match subcommand {
        "login" => login(message, github).await,
        "logout" => logout(&message).await,
        "prs" => {
            search(
                &message,
                &github,
                "is:pr is:open archived:false author:@me",
                "open pull requests",
            )
            .await
        }
        "reviews" => {
            let query = "is:pr is:open archived:false review-requested:@me";
            search(&message, &github, query, "pull requests waiting for your review").await
        }
        "me" => {
            // Without an `is:issue` or `is:pr` qualifier, search returns both.
            // `review-requested` also matches requests to a team the user is in.
            let query = "is:open archived:false (assignee:@me OR (is:pr review:none review-requested:@me))";
            search(&message, &github, query, "open issues and pull requests to handle").await
        }
        _ => status(&message).await,
    }
}

async fn status(message: &Message) -> anyhow::Result<()> {
    let linked = match message.db.github_account(&message.event.sender)? {
        Some(account) => format!("You're linked to GitHub as {}.", account.login),
        None => "You haven't linked a GitHub account.".to_owned(),
    };
    message.reply(&format!("{linked}\n\n{HELP}")).await
}

async fn login(message: Message, github: GitHub) -> anyhow::Result<()> {
    if message.db.find_user(&message.event.sender)?.is_none() {
        return message.reply("Send !register first, then !github login.").await;
    }

    let code = github.request_device_code().await?;
    let minutes = code.expires_in / 60;
    message
        .reply(&format!(
            "Go to {} and enter the code {} within {minutes} minutes. I'll let you know when it's done.",
            code.verification_uri, code.user_code
        ))
        .await?;

    // Waiting can take minutes, so do it in the background instead of holding
    // up the handling of other messages.
    tokio::spawn(async move {
        let user_id = &message.event.sender;
        let result = match github.wait_for_authorization(&code).await {
            Ok(authorization) => message
                .db
                .link_github(user_id, &authorization.login, &authorization.access_token)
                .map(|()| authorization.login),
            Err(error) => Err(error),
        };

        let text = match result {
            Ok(login) => {
                info!("Linked {user_id} to GitHub account {login}");
                format!("You're linked to GitHub as {login}. Try !github prs.")
            }
            Err(error) => {
                warn!("GitHub login for {user_id} failed: {error:#}");
                format!("Linking your GitHub account didn't work: {error}")
            }
        };
        if let Err(error) = message.reply(&text).await {
            warn!("Couldn't send the GitHub login result to {user_id}: {error:#}");
        }
    });

    Ok(())
}

async fn logout(message: &Message) -> anyhow::Result<()> {
    let text = if message.db.unlink_github(&message.event.sender)? {
        "Unlinked your GitHub account and deleted the token. To revoke the bot's access on GitHub too, \
         go to https://github.com/settings/applications."
    } else {
        "You haven't linked a GitHub account."
    };
    message.reply(text).await
}

async fn search(message: &Message, github: &GitHub, query: &str, description: &str) -> anyhow::Result<()> {
    let Some(account) = message.db.github_account(&message.event.sender)? else {
        return message
            .reply("Link your GitHub account first with !github login.")
            .await;
    };

    let results = match github.search_issues(&account.access_token, query, LIMIT).await {
        Ok(results) => results,
        Err(error) if error.is::<TokenRevoked>() => {
            message.db.unlink_github(&message.event.sender)?;
            return message
                .reply("GitHub no longer accepts your token, so I've unlinked your account. Run !github login again.")
                .await;
        }
        Err(error) => return Err(error),
    };

    if results.items.is_empty() {
        return message.reply(&format!("You have no {description}.")).await;
    }

    let heading = if results.total_count > results.items.len() as u64 {
        format!(
            "Your {description} ({} most recently updated of {}):",
            results.items.len(),
            results.total_count
        )
    } else {
        format!("Your {description}:")
    };

    let (plain, html) = format_items(&heading, &results.items);
    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}

/// The items grouped by repository, each group under a heading with the
/// repository's name. Repositories appear in the order of their first item,
/// so the most recently updated one comes first.
fn format_items(heading: &str, items: &[Issue]) -> (String, String) {
    let mut groups: Vec<(&str, Vec<&Issue>)> = Vec::new();
    for item in items {
        match groups
            .iter_mut()
            .find(|(repository, _)| *repository == item.repository())
        {
            Some((_, group)) => group.push(item),
            None => groups.push((item.repository(), vec![item])),
        }
    }

    let mut plain = heading.to_owned();
    let mut html = format!("<p>{}</p>", escape_html(heading));
    for (repository, group) in groups {
        plain.push_str(&format!("\n\n{repository}"));
        html.push_str(&format!("<p><strong>{}</strong></p><ul>", escape_html(repository)));
        for item in group {
            let kind = if item.is_pull_request() { "PR" } else { "Issue" };
            let reference = format!("{kind} #{}", item.number);
            plain.push_str(&format!("\n- {reference} {} {}", item.title, item.html_url));
            html.push_str(&format!(
                r#"<li><a href="{}">{}</a> {}</li>"#,
                escape_html(&item.html_url),
                escape_html(&reference),
                escape_html(&item.title)
            ));
        }
        html.push_str("</ul>");
    }
    (plain, html)
}

#[cfg(test)]
mod tests {
    use super::format_items;
    use crate::github::Issue;

    fn issue(url: &str, title: &str, pull_request: bool) -> Issue {
        let number: u64 = url.rsplit('/').next().unwrap().parse().unwrap();
        let mut json = serde_json::json!({ "number": number, "title": title, "html_url": url });
        if pull_request {
            json["pull_request"] = serde_json::json!({});
        }
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn items_are_grouped_by_repository() {
        let items = [
            issue("https://github.com/acme/web/pull/12", "Checkout", true),
            issue("https://github.com/acme/api/issues/3", "Timeouts", false),
            issue("https://github.com/acme/web/issues/9", "Typo", false),
        ];
        let (plain, html) = format_items("Your stuff:", &items);
        assert_eq!(
            plain,
            "Your stuff:\n\n\
             acme/web\n\
             - PR #12 Checkout https://github.com/acme/web/pull/12\n\
             - Issue #9 Typo https://github.com/acme/web/issues/9\n\n\
             acme/api\n\
             - Issue #3 Timeouts https://github.com/acme/api/issues/3"
        );
        assert!(html.contains("<p><strong>acme/web</strong></p><ul><li>"));
    }
}
