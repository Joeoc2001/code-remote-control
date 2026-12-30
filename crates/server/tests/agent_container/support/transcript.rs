use serde_json::{Value, json};

pub fn transcript(entries: &[Value]) -> String {
    entries.iter().map(|entry| format!("{entry}\n")).collect()
}

pub fn with(mut entry: Value, field: &str, value: impl Into<Value>) -> Value {
    entry[field] = value.into();
    entry
}

pub fn assistant(content: Value) -> Value {
    json!({ "type": "assistant", "message": { "role": "assistant", "content": [content] } })
}

pub fn tool_use(task_id: &str, name: &str, input: Value) -> Value {
    assistant(json!({ "type": "tool_use", "id": format!("toolu_{task_id}"), "name": name, "input": input }))
}

pub fn bash_tool_use(task_id: &str, command: &str, description: &str) -> Value {
    tool_use(task_id, "Bash", json!({ "command": command, "description": description, "run_in_background": true }))
}

pub fn task_stop(input: Value) -> Value {
    tool_use("stop", "TaskStop", input)
}

pub fn tool_result(task_id: &str, content: &str, result: Value) -> Value {
    let block = json!({ "tool_use_id": format!("toolu_{task_id}"), "type": "tool_result", "content": content });
    json!({ "type": "user", "message": { "role": "user", "content": [block] }, "toolUseResult": result })
}

pub fn shell_launch(task_id: &str, output_file: Option<&str>) -> Value {
    let output = output_file.map_or(String::new(), |file| {
        format!(
            " Output is being written to: {file}. You will be notified when it completes. To check interim output, use Read on that file path."
        )
    });
    tool_result(
        task_id,
        &format!("Command running in background with ID: {task_id}.{output}"),
        json!({ "stdout": "", "stderr": "", "interrupted": false, "isImage": false, "backgroundTaskId": task_id }),
    )
}

pub fn agent_launch(agent_id: &str) -> Value {
    let result = json!({
        "status": "async_launched",
        "isAsync": true,
        "agentId": agent_id,
        "description": "Implement the fix",
        "prompt": "...",
        "outputFile": format!("/tmp/agents/{agent_id}.output"),
    });
    tool_result(agent_id, "launched", result)
}

pub fn monitor_launch(task_id: &str, timeout_ms: u64, persistent: bool) -> Value {
    tool_result(
        task_id,
        &format!(
            "Monitor started (task {task_id}, expires in 1m unless the source ends first; events arrive as notifications)"
        ),
        json!({ "taskId": task_id, "timeoutMs": timeout_ms, "persistent": persistent }),
    )
}

pub fn monitor_event_text(task_id: &str, event: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task_id}</task-id>\n<summary>Monitor event: \"Watch the build log\"</summary>\n<event>{event}</event>\n</task-notification>"
    )
}

pub fn notification_text(task_id: &str, status: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task_id}</task-id>\n<status>{status}</status>\n<summary>Background command completed</summary>\n</task-notification>"
    )
}

pub fn queued(text: &str) -> Value {
    json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": "2026-08-30T04:51:51.359Z", "content": text })
}

pub fn delivered(text: &str) -> Value {
    let attachment = json!({ "type": "queued_command", "prompt": text, "commandMode": "task-notification" });
    json!({ "type": "attachment", "attachment": attachment })
}

pub fn as_user_text(text: &str) -> Value {
    let block = json!({ "type": "text", "text": format!("<system-reminder>\n{text}\n</system-reminder>") });
    json!({ "type": "user", "message": { "role": "user", "content": [block] } })
}

pub fn monitor_event(task_id: &str) -> Value {
    queued(&monitor_event_text(task_id, "first"))
}

pub fn completed(task_id: &str) -> Value {
    queued(&notification_text(task_id, "completed"))
}
