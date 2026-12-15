use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;
use tracing::{info, warn};

use super::{Message, escape_html};
use crate::github::{GitHub, TokenRevoked};

const HELP: &str = "GitHub commands (in a direct message with me):
!github login - link your GitHub account
!github logout - unlink it and forget the token
!github prs - your open pull requests
!github reviews - pull requests waiting for your review
!github me - open issues and pull requests assigned to you";

/// How many results the list commands show.
const LIMIT: u8 = 20;

/// `!github <subcommand>` links the sender's GitHub account through the OAuth
/// device flow and queries GitHub on their behalf.
pub async fn handle(message: Message) -> anyhow::Result<()> {
    let Some(github) = message.github.clone() else {
        return reply(
            &message,
            "GitHub isn't set up on this bot (GITHUB_CLIENT_ID is missing).",
        )
        .await;
    };

    // The login code and the results (private repos, issue titles) are only
    // meant for the sender, so don't post them where others can read along.
    if message.room.active_members_count() > 2 {
        return reply(&message, "GitHub commands only work in a direct message with me.").await;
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
            let query = "is:open archived:false assignee:@me";
            search(
                &message,
                &github,
                query,
                "open issues and pull requests assigned to you",
            )
            .await
        }
        _ => status(&message).await,
    }
}

async fn status(message: &Message) -> anyhow::Result<()> {
    let linked = match message.db.github_account(&message.event.sender)? {
        Some(account) => format!("You're linked to GitHub as {}.", account.login),
        None => "You haven't linked a GitHub account.".to_owned(),
    };
    reply(message, &format!("{linked}\n\n{HELP}")).await
}

async fn login(message: Message, github: GitHub) -> anyhow::Result<()> {
    if message.db.find_user(&message.event.sender)?.is_none() {
        return reply(&message, "Send !register first, then !github login.").await;
    }

    let code = github.request_device_code().await?;
    let minutes = code.expires_in / 60;
    reply(
        &message,
        &format!(
            "Go to {} and enter the code {} within {minutes} minutes. I'll let you know when it's done.",
            code.verification_uri, code.user_code
        ),
    )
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
        if let Err(error) = reply(&message, &text).await {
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
    reply(message, text).await
}

async fn search(message: &Message, github: &GitHub, query: &str, description: &str) -> anyhow::Result<()> {
    let Some(account) = message.db.github_account(&message.event.sender)? else {
        return reply(message, "Link your GitHub account first with !github login.").await;
    };

    let results = match github.search_issues(&account.access_token, query, LIMIT).await {
        Ok(results) => results,
        Err(error) if error.is::<TokenRevoked>() => {
            message.db.unlink_github(&message.event.sender)?;
            return reply(
                message,
                "GitHub no longer accepts your token, so I've unlinked your account. Run !github login again.",
            )
            .await;
        }
        Err(error) => return Err(error),
    };

    if results.items.is_empty() {
        return reply(message, &format!("You have no {description}.")).await;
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

    let mut plain = heading.clone();
    let mut html = format!("<p>{}</p><ul>", escape_html(&heading));
    for item in &results.items {
        let kind = if item.is_pull_request() { "PR" } else { "Issue" };
        let reference = format!("{kind} {}#{}", item.repository(), item.number);
        plain.push_str(&format!("\n- {reference} {} {}", item.title, item.html_url));
        html.push_str(&format!(
            r#"<li><a href="{}">{}</a> {}</li>"#,
            escape_html(&item.html_url),
            escape_html(&reference),
            escape_html(&item.title)
        ));
    }
    html.push_str("</ul>");

    message
        .room
        .send(RoomMessageEventContent::notice_html(plain, html))
        .await?;
    Ok(())
}

async fn reply(message: &Message, text: &str) -> anyhow::Result<()> {
    message.room.send(RoomMessageEventContent::notice_plain(text)).await?;
    Ok(())
}
