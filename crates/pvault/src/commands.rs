// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use pumpkin_plugin_api::{
    Context, Result, Server,
    command::{Command, CommandError, CommandNode, CommandSender, ConsumedArgs},
    command_wit::{Arg, ArgumentType, StringType},
    commands::CommandHandler,
    common::NamedColor,
    permission::{Permission, PermissionDefault, PermissionLevel},
    player::Player,
    text::TextComponent,
    uuid::Uuid,
};
use pvault_core::{ADMIN_SENDER, money::ParseAmountError, parse_amount};
use pvault_proto::{
    AccountId, Deposit, ErrorCode, Request, Response, SetBalance, Transfer, Withdraw, request,
    response,
};

use crate::language::{self, ENGLISH, Language};
use crate::service;

const TARGET: &str = "player";
const AMOUNT: &str = "amount";

const BALANCE_PERMISSION: &str = "PVault:command.balance";
const BALANCE_OTHER_PERMISSION: &str = "PVault:command.balance.other";
const PAY_PERMISSION: &str = "PVault:command.pay";
const ECO_PERMISSION: &str = "PVault:command.eco";
const RELOAD_PERMISSION: &str = "PVault:command.reload";

pub async fn register(context: &Context) -> Result<()> {
    // Pumpkin stores a single description at registration time for all clients.
    for permission in [
        Permission {
            node: BALANCE_PERMISSION.into(),
            description: ENGLISH.text("permission.balance"),
            default: PermissionDefault::Allow,
            children: Vec::new(),
        },
        Permission {
            node: BALANCE_OTHER_PERMISSION.into(),
            description: ENGLISH.text("permission.balance.other"),
            default: PermissionDefault::Op(PermissionLevel::Two),
            children: Vec::new(),
        },
        Permission {
            node: PAY_PERMISSION.into(),
            description: ENGLISH.text("permission.pay"),
            default: PermissionDefault::Allow,
            children: Vec::new(),
        },
        Permission {
            node: ECO_PERMISSION.into(),
            description: ENGLISH.text("permission.eco"),
            default: PermissionDefault::Op(PermissionLevel::Three),
            children: Vec::new(),
        },
        Permission {
            node: RELOAD_PERMISSION.into(),
            description: ENGLISH.text("permission.reload"),
            default: PermissionDefault::Op(PermissionLevel::Three),
            children: Vec::new(),
        },
    ] {
        context.register_permission(&permission)?;
    }

    let balance = Command::new(
        &[
            "balance".to_string(),
            "bal".to_string(),
            "money".to_string(),
        ],
        &ENGLISH.text("command.balance"),
    )
    .then(CommandNode::argument(TARGET, &ArgumentType::Players).execute(BalanceCommand))
    .execute(BalanceCommand);
    context
        .register_command(balance, BALANCE_PERMISSION.to_owned())
        .await;

    let pay = Command::new(&["pay".to_string()], &ENGLISH.text("command.pay"))
        .then(CommandNode::argument(TARGET, &ArgumentType::Players).then(amount_node(PayCommand)));
    context
        .register_command(pay, PAY_PERMISSION.to_owned())
        .await;

    let mut eco = Command::new(&["eco".to_string()], &ENGLISH.text("command.eco"));
    for (verb, action) in [
        ("give", Action::Give),
        ("take", Action::Take),
        ("set", Action::Set),
    ] {
        let target = CommandNode::argument(TARGET, &ArgumentType::Players)
            .then(amount_node(EcoCommand(action)));
        let literal = CommandNode::literal(verb).then(target);
        eco = eco.then(literal);
    }
    let reset = CommandNode::literal("reset").then(
        CommandNode::argument(TARGET, &ArgumentType::Players).execute(EcoCommand(Action::Reset)),
    );
    eco = eco.then(reset);
    context
        .register_command(eco, ECO_PERMISSION.to_owned())
        .await;

    let dir = PathBuf::from(context.get_data_folder()).join("lang");
    let pvault = Command::new(&["pvault".to_string()], &ENGLISH.text("command.pvault"))
        .then(CommandNode::literal("reload").execute(ReloadCommand(dir)));
    context
        .register_command(pvault, RELOAD_PERMISSION.to_owned())
        .await;

    Ok(())
}

struct ReloadCommand(PathBuf);

impl CommandHandler for ReloadCommand {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        if !sender.has_permission(RELOAD_PERMISSION.to_owned()).await {
            return Err(failed(
                &Language::for_sender(&sender),
                "error.permission_denied",
            ));
        }
        let count = language::reload(&self.0).map_err(|error| {
            tracing::warn!("cannot reload language packs: {error}");
            failed(&Language::for_sender(&sender), "reload.failed")
        })?;
        let message = Language::for_sender(&sender)
            .format("reload.success", &[("count", &count.to_string())]);
        reply(&sender, &message, NamedColor::Green);
        Ok(1)
    }
}

fn amount_node<H: CommandHandler + 'static>(handler: H) -> CommandNode {
    CommandNode::argument(AMOUNT, &ArgumentType::String(StringType::SingleWord)).execute(handler)
}

struct BalanceCommand;

impl CommandHandler for BalanceCommand {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let targets = players(&args);

        if targets.is_empty() {
            let player = require_player(&sender)?;
            let lang = &Language::for_player(&player);
            let balance = balance_of(&player, lang)?;
            reply(
                &sender,
                &lang.format("balance.self", &[("balance", &balance)]),
                NamedColor::Green,
            );
            return Ok(1);
        }

        let lang = &Language::for_sender(&sender);
        if !sender
            .has_permission(BALANCE_OTHER_PERMISSION.to_owned())
            .await
        {
            return Err(failed(lang, "error.permission_denied"));
        }
        for target in &targets {
            let balance = balance_of(target, lang)?;
            reply(
                &sender,
                &lang.format(
                    "balance.other",
                    &[("player", &target.get_name()), ("balance", &balance)],
                ),
                NamedColor::Green,
            );
        }
        Ok(1)
    }
}

struct PayCommand;

impl CommandHandler for PayCommand {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let payer = require_player(&sender)?;
        let lang = &Language::for_player(&payer);
        let target = single_target(&args, lang)?;
        if uuid_bytes(&target.get_id()) == uuid_bytes(&payer.get_id()) {
            return Err(failed(lang, "pay.self"));
        }
        let amount = amount(&args, lang)?;

        let response = execute(
            lang,
            request::Body::Transfer(Transfer {
                from: Some(AccountId::player(uuid_bytes(&payer.get_id()))),
                to: Some(AccountId::player(uuid_bytes(&target.get_id()))),
                amount,
                reason: format!("/pay from {}", payer.get_name()),
            }),
        )?;

        match response.body {
            Some(response::Body::Transfer(result)) => {
                let paid = format_amount(amount, lang)?;
                reply(
                    &sender,
                    &lang.format(
                        "pay.sent",
                        &[("amount", &paid), ("player", &target.get_name())],
                    ),
                    NamedColor::Green,
                );
                let left = format_amount(result.from.map_or(0, |balance| balance.amount), lang)?;
                reply(
                    &sender,
                    &lang.format("pay.remaining", &[("balance", &left)]),
                    NamedColor::Gray,
                );

                let received = Language::for_player(&target).format(
                    "pay.received",
                    &[("player", &payer.get_name()), ("amount", &paid)],
                );
                let note = TextComponent::text(&received).color_named(NamedColor::Green);
                target.send_system_message(note, false);
                Ok(1)
            }
            _ => Err(response_error(&response, lang)),
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Give,
    Take,
    Set,
    Reset,
}

struct EcoCommand(Action);

impl CommandHandler for EcoCommand {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        let lang = &Language::for_sender(&sender);
        let targets = players(&args);
        if targets.is_empty() {
            return Err(failed(lang, "error.no_players"));
        }

        let amount = match self.0 {
            Action::Reset => {
                with_service(lang, |service| service.economy().config().starting_balance)?
            }
            _ => amount(&args, lang)?,
        };

        for target in &targets {
            let account = AccountId::player(uuid_bytes(&target.get_id()));
            let reason = format!("/eco by {}", sender.get_name());
            let body = match self.0 {
                Action::Give => request::Body::Deposit(Deposit {
                    account: Some(account),
                    amount,
                    reason,
                }),
                Action::Take => request::Body::Withdraw(Withdraw {
                    account: Some(account),
                    amount,
                    reason,
                }),
                Action::Set | Action::Reset => request::Body::SetBalance(SetBalance {
                    account: Some(account),
                    amount,
                    reason,
                }),
            };

            let response = execute(lang, body)?;
            match response.body {
                Some(response::Body::Balance(balance)) => {
                    let now = format_amount(balance.amount, lang)?;
                    reply(
                        &sender,
                        &lang.format(
                            "eco.updated",
                            &[("player", &target.get_name()), ("balance", &now)],
                        ),
                        NamedColor::Green,
                    );
                }
                _ => return Err(response_error(&response, lang)),
            }
        }
        Ok(1)
    }
}

fn with_service<T>(
    lang: &Language,
    f: impl FnOnce(&mut service::Service) -> T,
) -> Result<T, CommandError> {
    service::with(f).ok_or_else(|| failed(lang, "error.loading"))
}

fn execute(lang: &Language, body: request::Body) -> Result<Response, CommandError> {
    with_service(lang, |service| {
        service.execute(ADMIN_SENDER, &Request::new(body))
    })
}

fn balance_of(player: &Player, lang: &Language) -> Result<String, CommandError> {
    let account = AccountId::player(uuid_bytes(&player.get_id()));
    let response = execute(
        lang,
        request::Body::GetBalance(pvault_proto::GetBalance {
            account: Some(account),
        }),
    )?;

    match response.body {
        Some(response::Body::Balance(balance)) => format_amount(balance.amount, lang),
        _ => Err(response_error(&response, lang)),
    }
}

fn format_amount(amount: i64, lang: &Language) -> Result<String, CommandError> {
    with_service(lang, |service| service.format(amount))
}

fn players(args: &ConsumedArgs) -> Vec<Player> {
    match args.get_value(TARGET) {
        Arg::Players(players) => players,
        _ => Vec::new(),
    }
}

fn single_target(args: &ConsumedArgs, lang: &Language) -> Result<Player, CommandError> {
    let mut targets = players(args);
    if targets.len() != 1 {
        return Err(failed(lang, "error.one_player"));
    }
    Ok(targets.remove(0))
}

fn amount(args: &ConsumedArgs, lang: &Language) -> Result<i64, CommandError> {
    let Arg::Simple(text) = args.get_value(AMOUNT) else {
        return Err(failed(lang, "error.amount_required"));
    };
    let digits = with_service(lang, |service| service.economy().config().fraction_digits)?;

    parse_amount(&text, digits).map_err(|error| match error {
        ParseAmountError::Empty => failed(lang, "error.amount_required"),
        ParseAmountError::NotANumber => failed(lang, "error.not_a_number"),
        ParseAmountError::TooLarge => failed(lang, "error.too_large"),
        ParseAmountError::TooPrecise { allowed } => {
            let message = lang.format("error.too_precise", &[("digits", &allowed.to_string())]);
            CommandError::CommandFailed(TextComponent::text(&message))
        }
    })
}

fn require_player(sender: &CommandSender) -> Result<Player, CommandError> {
    sender
        .as_player()
        .ok_or_else(|| failed(&ENGLISH, "error.player_only"))
}

fn uuid_bytes(uuid: &Uuid) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&uuid.high.to_be_bytes());
    bytes[8..].copy_from_slice(&uuid.low.to_be_bytes());
    bytes
}

fn response_error(response: &Response, lang: &Language) -> CommandError {
    let code = match &response.body {
        Some(response::Body::Error(error)) => error.code(),
        _ => ErrorCode::Unspecified,
    };
    let key = match code {
        ErrorCode::Unspecified => "error.unexpected",
        ErrorCode::Malformed => "error.malformed",
        ErrorCode::VersionMismatch => "error.version_mismatch",
        ErrorCode::UnknownRequest => "error.unknown_request",
        ErrorCode::InvalidAccount => "error.invalid_account",
        ErrorCode::AccountNotFound => "error.account_not_found",
        ErrorCode::AccountExists => "error.account_exists",
        ErrorCode::InsufficientFunds => "error.insufficient_funds",
        ErrorCode::InvalidAmount => "error.invalid_amount",
        ErrorCode::PermissionDenied => "error.permission_denied",
        ErrorCode::Overflow => "error.overflow",
        ErrorCode::StorageError => "error.storage",
    };
    failed(lang, key)
}

fn reply(sender: &CommandSender, message: &str, color: NamedColor) {
    let text = TextComponent::text(message).color_named(color);
    sender.send_message(text);
}

fn failed(lang: &Language, key: &str) -> CommandError {
    CommandError::CommandFailed(TextComponent::text(&lang.text(key)))
}
