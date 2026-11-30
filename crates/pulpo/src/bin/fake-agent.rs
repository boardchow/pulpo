use std::fs::File;
use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn send(message: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{message}").unwrap();
    out.flush().unwrap();
}

fn respond(id: &Value, result: Value) {
    send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn update(session: &Value, update: Value) {
    send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }));
}

fn say(session: &Value, text: &str) {
    update(session, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
}

fn model(current: &str) -> Value {
    json!([{
        "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": current,
        "options": [{ "value": "fast", "name": "Fast" }, { "value": "smart", "name": "Smart" }]
    }, {
        "id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": "high",
        "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }]
    }])
}

fn main() {
    let mut log = std::env::var_os("FAKE_AGENT_LOG").map(|path| File::options().create(true).append(true).open(path).unwrap());
    if let Some(log) = &mut log {
        writeln!(log, "pid {}", std::process::id()).unwrap();
        if let Ok(tab) = std::env::var("PULPO_TAB") {
            writeln!(log, "tab {tab}").unwrap();
        }
    }
    let mut sessions = 0;
    let mut async_tasks = false;
    let mut subagents = false;
    let mut turn: Option<(Value, Value)> = None;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let (id, params) = (&message["id"], &message["params"]);
        let session = &params["sessionId"];
        let Some(method) = message["method"].as_str() else {
            let Some(outcome) = message["result"]["outcome"].as_object() else { continue };
            let Some((prompt, session)) = turn.take() else { continue };
            if outcome.get("optionId") == Some(&json!("allow")) {
                update(&session, json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }]
                }));
            }
            respond(&prompt, json!({ "stopReason": "end_turn" }));
            continue;
        };
        if let Some(log) = &mut log {
            writeln!(log, "{method}").unwrap();
            for link in params["prompt"].as_array().into_iter().flatten().filter(|b| b["type"] == "resource_link") {
                writeln!(log, "uri {}", link["uri"].as_str().unwrap_or_default()).unwrap();
            }
        }
        match method {
            "initialize" => {
                let air = params["clientCapabilities"]["_meta"]["jetbrains"]["air"]["capabilities"].as_array();
                async_tasks = air.is_some_and(|c| c.contains(&json!("asyncTasks")));
                subagents = air.is_some_and(|c| c.contains(&json!("nativeSubagentSessions")));
                respond(id, json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "loadSession": std::env::var_os("FAKE_AGENT_NO_LOAD").is_none() },
                    "_meta": { "steering": { "supported": std::env::var_os("FAKE_AGENT_NO_STEER").is_none() } }
                }));
            }
            "session/new" => {
                sessions += 1;
                let session = json!(format!("s-{}-{sessions}", std::process::id()));
                respond(id, json!({
                    "sessionId": session,
                    "modes": { "currentModeId": "default", "availableModes": [{ "id": "default", "name": "Default" }, { "id": "plan", "name": "Plan" }] },
                    "configOptions": model("fast")
                }));
                update(&session, json!({ "sessionUpdate": "available_commands_update", "availableCommands": [{ "name": "review", "description": "Review the changes" }] }));
            }
            "session/load" => {
                say(session, "replayed");
                respond(id, json!({}));
            }
            "session/set_mode" => {
                respond(id, json!({}));
                update(session, json!({ "sessionUpdate": "current_mode_update", "currentModeId": params["modeId"] }));
            }
            "session/set_config_option" => {
                let options = model(params["value"].as_str().unwrap_or("fast"));
                respond(id, json!({ "configOptions": options }));
                update(session, json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
            }
            "_session/steering" => match turn.take() {
                Some((prompt, _)) if params["prompt"][0]["text"] == "late" => {
                    respond(&prompt, json!({ "stopReason": "end_turn" }));
                    respond(id, json!({ "outcome": "promptRequired" }));
                }
                Some(running) if params["prompt"][0]["text"] == "refuse" => {
                    turn = Some(running);
                    respond(id, json!({ "outcome": "promptRequired" }));
                }
                Some((prompt, session)) => {
                    respond(id, json!({ "outcome": "injected" }));
                    say(&session, "steered: ");
                    say(&session, params["prompt"][0]["text"].as_str().unwrap_or(""));
                    respond(&prompt, json!({ "stopReason": "end_turn" }));
                }
                None => respond(id, json!({ "outcome": "promptRequired" })),
            },
            "session/cancel" => {
                if let Some((prompt, _)) = turn.take() {
                    respond(&prompt, json!({ "stopReason": "cancelled" }));
                }
            }
            "session/prompt" => match params["prompt"][0]["text"].as_str().unwrap_or("") {
                "ask" => {
                    update(session, json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run ls", "kind": "execute", "status": "pending" }));
                    send(json!({
                        "jsonrpc": "2.0", "id": "permission", "method": "session/request_permission",
                        "params": {
                            "sessionId": session,
                            "toolCall": { "toolCallId": "t1" },
                            "options": [
                                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                                { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
                            ]
                        }
                    }));
                    turn = Some((id.clone(), session.clone()));
                }
                "wait" => turn = Some((id.clone(), session.clone())),
                "crash" => {
                    eprintln!("boom");
                    std::process::exit(3);
                }
                "background" if async_tasks => {
                    for (task, description) in [("b1", "Build the app"), ("b2", "Watch the tests")] {
                        update(session, json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": task, "name": "Background task", "taskType": "shell", "description": description }));
                    }
                    update(session, json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "b2", "state": "completed" }));
                    respond(id, json!({ "stopReason": "end_turn" }));
                }
                "subagent" if subagents => {
                    update(session, json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "c1", "name": "Review the change", "task": "Review", "capabilities": {} }));
                    let child = json!("c1");
                    update(&child, json!({ "sessionUpdate": "config_option_update", "configOptions": [] }));
                    update(&child, json!({ "sessionUpdate": "tool_call", "toolCallId": "c1-t1", "title": "git diff", "kind": "execute", "status": "completed" }));
                    update(&child, json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Hmm." } }));
                    say(&child, "Looks ");
                    say(&child, "good.");
                    respond(id, json!({ "stopReason": "end_turn" }));
                }
                "settle" => {
                    update(session, json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "b1", "state": "failed" }));
                    update(session, json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "c1", "state": "completed" }));
                    respond(id, json!({ "stopReason": "end_turn" }));
                }
                "bash" => {
                    say(session, "Run this:\n\n```bash\necho hi\n```\n");
                    respond(id, json!({ "stopReason": "end_turn" }));
                }
                text => {
                    say(session, "echo: ");
                    say(session, text);
                    respond(id, json!({ "stopReason": "end_turn" }));
                }
            },
            _ if !id.is_null() => send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } })),
            _ => {}
        }
    }
}
