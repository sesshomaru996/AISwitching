CREATE TABLE `conversation_summaries` (
    `conversation_id` text,
    `title` text NOT NULL DEFAULT "",
    `preview` text NOT NULL DEFAULT "",
    `step_count` integer NOT NULL DEFAULT 0,
    `last_modified_time` datetime NOT NULL,
    `workspace_uris` text NOT NULL,
    `status` text NOT NULL DEFAULT "",
    `source` text NOT NULL DEFAULT "",
    `project_id` text NOT NULL DEFAULT "",
    `agent_name` text NOT NULL DEFAULT "",
    `parent_conversation_id` text NOT NULL DEFAULT "",
    `nesting_depth` integer NOT NULL DEFAULT 0,
    `battle_id` text NOT NULL DEFAULT "",
    `winning_conversation_id` text NOT NULL DEFAULT "",
    `not_fully_idle` numeric NOT NULL DEFAULT false,
    `killed` numeric NOT NULL DEFAULT false,
    `last_user_input_time` datetime NOT NULL,
    `last_user_input_step_index` integer NOT NULL DEFAULT -1,
    `app_data_dir` text NOT NULL DEFAULT "",
    `raw_summary` blob,
    `group_id` TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (`conversation_id`)
);

CREATE INDEX `idx_conversation_summaries_last_user_input_time`
    ON `conversation_summaries`(`last_user_input_time`);
CREATE INDEX `idx_conversation_summaries_last_modified_time`
    ON `conversation_summaries`(`last_modified_time`);

CREATE VIRTUAL TABLE conversations_fts USING fts5(
    conversation_id UNINDEXED,
    chunk_index UNINDEXED,
    chunk_first_step UNINDEXED,
    chunk_last_step UNINDEXED,
    last_modified_time UNINDEXED,
    step_count UNINDEXED,
    last_step_created_at UNINDEXED,
    archived UNINDEXED,
    user_step_byte_offsets UNINDEXED,
    agent_step_byte_offsets UNINDEXED,
    title,
    workspace,
    project,
    user_body,
    agent_body,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '1 2 3'
);

INSERT INTO `conversation_summaries` (
    conversation_id, title, preview, step_count, last_modified_time,
    workspace_uris, status, source, project_id, agent_name,
    parent_conversation_id, nesting_depth, battle_id, winning_conversation_id,
    not_fully_idle, killed, last_user_input_time, last_user_input_step_index,
    app_data_dir, raw_summary, group_id
) VALUES
(
    '22222222-2222-4222-8222-222222222222',
    'Inspect demo-app session',
    'Inspection complete for demo-app.',
    6,
    '2026-12-14T10:00:04.200Z',
    '["file:///c%3A/Projects/demo-app"]',
    'CASCADE_RUN_STATUS_RUNNING',
    '',
    'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
    '',
    '',
    0,
    '',
    '',
    1,
    0,
    '2026-12-14T10:00:00.000Z',
    0,
    'antigravity-cli',
    X'0a0464656d6f',
    ''
),
(
    '33333333-3333-4333-8333-333333333333',
    'Summarize test fixtures',
    'All synthetic fixtures validated.',
    4,
    '2026-12-14T11:00:00.000Z',
    '["file:///c%3A/Projects/demo-app"]',
    'CASCADE_RUN_STATUS_IDLE',
    '',
    'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
    '',
    '',
    0,
    '',
    '',
    0,
    0,
    '2026-12-14T10:59:00.000Z',
    0,
    'antigravity-cli',
    NULL,
    ''
);
