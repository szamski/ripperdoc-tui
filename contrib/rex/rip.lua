-- ripperdoc actions for Rex: work with the thread of the pane you are in, from the keyboard,
-- the palette (`rex actions`) or the command line (`rex do rip_send`).
--
-- Install: add one line to Rex's init.lua (adjust the path to this repository), then
-- `rex config reload`:
--   dofile(os.getenv("HOME") .. "/code/ripperdoc-tui/contrib/rex/rip.lua")
-- Bind what you use, for example:
--   rex.bind("cmd+shift+o", "rip_open")
--   rex.bind("cmd+shift+s", "rip_send")
--   rex.bind("cmd+shift+a", "rip_approve")
--
--   rip_open      open `rip` on a thread (picker, or `thread=ID`) in a split to the right
--   rip_send      send text to the thread of this pane: `text=...`, else what a program here
--                 copied last (the text you selected in rip, copied with the mouse), else the
--                 end of this pane's screen as a code block (a job's output)
--   rip_approve   answer the approval requests waiting in the thread of this pane (asks for each)
--
-- "The thread of this pane" is the one `rip tui --thread ID` told Rex (OSC 7577) when it started
-- there, on whichever host it runs (`--host` and `--remote` of that command are used again);
-- `thread=ID` names another one. Like ripperdoc.lua this runs `~/.local/bin/rip`, or RIP_BIN.

local RIP = os.getenv("RIP_BIN") or (os.getenv("HOME") .. "/.local/bin/rip") -- rex.exec has no login PATH
local TERMINAL = "com.superlogical.terminal"
local MAX_TEXT = 16000 -- bytes of a pane's screen sent as a message
local TAIL_LINES = 60

-- `{ "rip", "--host", "mini", "tui", "--thread", ID }` -> { "--host", "mini" }, ID. The global
-- options before `tui` are kept (not `--token`: a secret stays out of argv, use a saved host).
local function parse_resume(cmd)
  local prefix, id = {}, nil
  local i = 2
  while cmd[i] ~= nil and cmd[i] ~= "tui" do
    if cmd[i] == "--token" then
      i = i + 2
    else
      prefix[#prefix + 1] = cmd[i]
      i = i + 1
    end
  end
  for j = i, #cmd - 1 do
    if cmd[j] == "--thread" then id = cmd[j + 1] end
  end
  if id == nil or cmd[i] ~= "tui" then return nil end
  return prefix, id
end

-- The thread (and the global options of its host) of the pane, or nil.
local function pane_thread(ctx)
  local r = rex.block.call(TERMINAL, "program_resume_records", { block_id = ctx.block_id })
  local best, prefix, id
  for _, rec in ipairs(r and r.records or {}) do
    local p, t = parse_resume(rec.command or {})
    if t ~= nil and (best == nil or rec.chosen) then best, prefix, id = rec, p, t end
  end
  return prefix, id
end

local function rip(prefix, args, opts)
  local argv = { RIP }
  for _, a in ipairs(prefix) do argv[#argv + 1] = a end
  for _, a in ipairs(args) do argv[#argv + 1] = a end
  local r, err = rex.exec(argv, opts or { timeout = 20 })
  if r == nil then error("rip: " .. tostring(err), 0) end
  return r
end

local function must(r, what)
  if not r.ok then
    error(what .. ": " .. (r.stderr ~= "" and r.stderr:gsub("%s+$", "") or tostring(r.code)), 0)
  end
  return r
end

local function target(ctx, args)
  if args.thread ~= nil then return {}, args.thread end
  local prefix, id = pane_thread(ctx)
  if id == nil then error("no ripperdoc thread in this pane (pass thread=ID)", 0) end
  return prefix, id
end

-- Selected text (what a program in the pane copied last, within a minute), else the end of the
-- screen.
local function text_of(ctx)
  local c = rex.block.call(TERMINAL, "clipboard_read", { block_id = ctx.block_id, max_bytes = MAX_TEXT })
  if c ~= nil and c.data ~= nil and c.data:match("%S") then return c.data end
  local f = rex.block.call(TERMINAL, "format", { block_id = ctx.block_id, format = "text", trim = true, unwrap = true })
  local lines = {}
  for line in ((f and f.content or "") .. "\n"):gmatch("(.-)\n") do lines[#lines + 1] = line end
  while #lines > 0 and lines[#lines] == "" do lines[#lines] = nil end
  local from = math.max(1, #lines - TAIL_LINES + 1)
  local tail = table.concat(lines, "\n", from)
  if tail == "" then error("nothing to send: select text in rip first, or pass text=...", 0) end
  return "```\n" .. tail:sub(-MAX_TEXT) .. "\n```"
end

local function send(ctx, args)
  local prefix, id = target(ctx, args)
  local text = args.text or text_of(ctx)
  must(rip(prefix, { "send", id, text }), "rip send")
end

-- The approval requests still waiting, from the thread's events (`rip tail` follows for ever,
-- so it is stopped after it has replayed the log): the ones after the last state change that is
-- not "awaiting_approval", as in rip-proto's `pending_approvals`.
local function pending(events)
  local out = {}
  for _, ev in ipairs(events) do
    if ev.kind == "state_changed" and ev.payload.state ~= "awaiting_approval" then
      out = {}
    elseif ev.kind == "approval_request" then
      out[#out + 1] = ev.payload
    end
  end
  return out
end

local function events_of(prefix, id)
  local r = rip(prefix, { "tail", id, "--json" }, { timeout = 3 })
  if not r.ok and not r.timed_out then must(r, "rip tail") end
  local events = {}
  for line in r.stdout:gmatch("[^\n]+") do
    local ok, ev = pcall(rex.json.decode, line)
    if ok and type(ev) == "table" and ev.payload ~= nil then events[#events + 1] = ev end
  end
  return events
end

local function approve(ctx, args)
  local prefix, id = target(ctx, args)
  local waiting = pending(events_of(prefix, id))
  local asked = 0
  for _, req in ipairs(waiting) do
    -- A question needs an answer, not a yes: that stays in rip.
    if req.questions == nil or #req.questions == 0 then
      asked = asked + 1
      local tc = req.tool_call or {}
      local call = tostring(tc.title or tc.name or "") .. " " .. rex.json.encode(tc.rawInput or tc.input or {})
      local choice = rex.ui.pick{
        title = "ripperdoc: approve?",
        items = {
          { id = "allow", title = "Allow", subtitle = call:sub(1, 200), icon = "terminal" },
          { id = "deny", title = "Deny", subtitle = call:sub(1, 200), icon = "terminal" },
        },
      }
      if choice == nil then return end
      must(rip(prefix, { "approve", id, req.request_id, choice }), "rip approve")
    end
  end
  if asked == 0 then error("nothing waits for approval in this thread", 0) end
end

local function open(ctx, args)
  local id = args.thread
  local list = rex.json.decode(must(rip({}, { "ls", "--json" }), "rip ls").stdout)
  local by_id, items = {}, {}
  for i, t in ipairs(list) do
    by_id[t.id] = t
    if i <= 2000 then -- Rex's limit for a picker
      items[#items + 1] = { id = t.id, title = t.title, subtitle = t.cwd, detail = t.state .. " · " .. t.agent, icon = "terminal" }
    end
  end
  if id == nil then
    id = rex.ui.pick{ title = "ripperdoc thread", placeholder = "Filter threads", items = items }
    if id == nil then return end
  end
  local t = by_id[id]
  if t == nil then error("no such thread: " .. id, 0) end
  local res, err = rex.session.new_split{
    session_id = ctx.session_id,
    anchor_id = ctx.block_id,
    direction = "horizontal",
    side = "after",
    layout = rex.layout.block{
      flavor = TERMINAL .. ".shell",
      label = t.title,
      options = { cwd = t.cwd, command = { RIP, "tui", "--thread", t.id } },
    },
    focus = true,
  }
  if res == nil then error(err, 0) end
end

local thread_arg = { thread = "string?" }
rex.action{ name = "rip_open", title = "ripperdoc: Open Thread", args = thread_arg, run = open }
rex.action{ name = "rip_send", title = "ripperdoc: Send Selection or Output to Thread",
  args = { thread = "string?", text = "string?" }, run = send }
rex.action{ name = "rip_approve", title = "ripperdoc: Approve Waiting Requests", args = thread_arg, run = approve }

-- For the test of the parsers only: `rex do FILE` would try to print what a file returns.
if RIP_LUA_EXPORT then return { parse_resume = parse_resume, pending = pending } end
