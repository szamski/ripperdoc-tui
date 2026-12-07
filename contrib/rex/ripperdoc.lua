-- ripperdoc key mode for Rex: open ripperdoc threads from the keyboard.
--
-- Load it from your Rex init.lua with one line (adjust the path to this repository):
--   dofile(os.getenv("HOME") .. "/code/ripperdoc-tui/contrib/rex/ripperdoc.lua")
-- then `rex config reload`.
--
-- Press ENTER_KEY, then one key:
--   n / shift+n   new thread (`rip`) in a split to the right / in a new tab, in this pane's cwd
--   t / shift+t   pick a thread (newest first) and open it (`rip tui --thread ID`) in a split / a new tab
--   w             `rip watch --all-hosts` in a new tab: Rex notifications for every host's threads
--   Esc           leave the mode
-- The mode is one-shot: it ends after any shortcut.

local ENTER_KEY = "cmd+shift+r" -- change me
local RIP = os.getenv("RIP_BIN") or (os.getenv("HOME") .. "/.local/bin/rip") -- rex.exec has no login PATH

local MODE = "rip"
local TERMINAL = "com.superlogical.terminal"
local SHELL = TERMINAL .. ".shell"

-- The pane's cwd: what its shell last reported (a file:// URL after OSC 7), else where its
-- foreground program runs (a pane that started `rip` directly never ran a shell). nil: unknown.
local function pane_cwd(ctx)
  local args = { block_id = ctx.block_id }
  local r = rex.block.call(TERMINAL, "pwd", args)
  local p = r and r.pwd
  if p ~= nil and p ~= "" then
    return (p:gsub("^file://[^/]*", ""):gsub("%%(%x%x)", function(h) return string.char(tonumber(h, 16)) end))
  end
  r = rex.block.call(TERMINAL, "process", args)
  local fg = r and (r.foreground or r.child)
  return fg and fg.cwd
end

-- Run `command` in a split to the right of the current pane or in a new tab.
local function open(ctx, where, cwd, command, label)
  local layout = rex.layout.block{
    flavor = SHELL,
    label = label,
    options = { cwd = cwd, command = command },
  }
  local res, err
  if where == "split" then
    res, err = rex.session.new_split{
      session_id = ctx.session_id,
      anchor_id = ctx.block_id,
      direction = "horizontal",
      side = "after",
      layout = layout,
      focus = true,
    }
  else
    res, err = rex.session.new_window{
      session_id = ctx.session_id,
      layout = layout,
      window_label = label,
    }
  end
  if res == nil then error(err, 0) end
end

-- `rip ls --json`: [{id,title,cwd,state,agent,updated_at}], newest first.
local function threads()
  local r, err = rex.exec({ RIP, "ls", "--json" }, { timeout = 20 })
  if r == nil then error("rip ls: " .. tostring(err), 0) end
  if not r.ok then error("rip ls failed: " .. (r.stderr ~= "" and r.stderr or tostring(r.code)), 0) end
  return rex.json.decode(r.stdout)
end

local function tilde(path)
  local home = os.getenv("HOME")
  if home and path:sub(1, #home + 1) == home .. "/" then return "~" .. path:sub(#home + 1) end
  return path
end

-- ponytail: the picker lists the 2000 newest threads (Rex's limit); add a filter in `rip ls` if
-- anyone has more.
local function pick(ctx, where, args)
  local list = threads()
  local by_id, items = {}, {}
  for i, t in ipairs(list) do
    by_id[t.id] = t
    if i <= 2000 then
      items[#items + 1] = {
        id = t.id,
        title = t.title,
        subtitle = tilde(t.cwd),
        detail = t.state .. " · " .. t.agent,
        icon = "terminal",
      }
    end
  end
  -- `rex do FILE --action rip_thread thread=ID` skips the picker (scripts, tests).
  local id = args.thread
  if id == nil then
    local why
    id, why = rex.ui.pick{ title = "ripperdoc thread", placeholder = "Filter threads", items = items }
    if id == nil then
      if why ~= "cancelled" then rex.log("warn", "ripperdoc: picker " .. tostring(why)) end
      return
    end
  end
  local t = by_id[id]
  if t == nil then error("no such thread: " .. id, 0) end
  open(ctx, where, t.cwd, { RIP, "tui", "--thread", t.id }, t.title)
end

local function new(ctx, where)
  open(ctx, where, pane_cwd(ctx), { RIP }, "rip")
end

-- Headless notifier: sets this tab's block status when a thread needs you or finishes. Leave the
-- tab open (or start `rip watch --all-hosts` from your shell profile in a pane you keep).
local function watch(ctx)
  open(ctx, "tab", pane_cwd(ctx), { RIP, "watch", "--all-hosts" }, "ripperdoc watch")
end

local thread_args = { thread = "string?" }
rex.action{ name = "rip_new", title = "ripperdoc: New Thread (split)", run = function(ctx) new(ctx, "split") end }
rex.action{ name = "rip_new_tab", title = "ripperdoc: New Thread (tab)", run = function(ctx) new(ctx, "tab") end }
rex.action{ name = "rip_thread", title = "ripperdoc: Open Thread (split)", args = thread_args,
  run = function(ctx, args) pick(ctx, "split", args) end }
rex.action{ name = "rip_watch", title = "ripperdoc: Watch All Hosts (tab)", run = function(ctx) watch(ctx) end }
rex.action{ name = "rip_thread_tab", title = "ripperdoc: Open Thread (tab)", args = thread_args,
  run = function(ctx, args) pick(ctx, "tab", args) end }

-- Exclusive: a stray key must not reach the terminal while the mode waits.
rex.mode(MODE, { exclusive = true })
rex.bind(ENTER_KEY, "client.mode.enter", { name = MODE, once = true })
rex.bind(MODE .. "/n", "rip_new")
rex.bind(MODE .. "/shift+n", "rip_new_tab")
rex.bind(MODE .. "/t", "rip_thread")
rex.bind(MODE .. "/shift+t", "rip_thread_tab")
rex.bind(MODE .. "/w", "rip_watch")
