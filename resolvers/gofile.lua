-- Gofile public file/folder resolver.
-- Creates an ephemeral guest account token and calls the Gofile contents API.

local API = "https://api.gofile.io"
local WEB = "https://gofile.io"
local WEBSITE_TOKEN = "4fd6sg89d7s6"
local MAX_ITEMS = 500
local MAX_FOLDER_DEPTH = 2

meta = {
  id = "gofile",
  version = "1.0.0",
  domains = { "gofile.io" },
}

local function host_is(url, domain)
  local host = string.match(url, "^%a+://([^/?#]+)")
  if not host then
    return false
  end
  host = string.lower(host)
  host = string.gsub(host, ":%d+$", "")
  if host == domain then
    return true
  end
  return string.sub(host, -#("." .. domain)) == "." .. domain
end

local function fail(kind, message)
  return { ok = false, error = kind, message = message }
end

local function map_status(label, resp)
  if resp.status == 429 then
    return fail("RateLimited", label .. " rate limit exceeded (HTTP 429)")
  end
  if resp.status == 401 or resp.status == 403 then
    return fail("LoginRequired", label .. " requires authentication (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status == 404 or resp.status == 410 then
    return fail("Offline", label .. " content not found (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status < 200 or resp.status >= 300 then
    return fail("Offline", label .. " returned HTTP " .. tostring(resp.status))
  end
  return nil
end

local function map_payload_status(label, status)
  if status == nil or status == "ok" then
    return nil
  end
  local lower = string.lower(tostring(status))
  if string.find(lower, "notfound", 1, true) then
    return fail("Offline", label .. " content not found (" .. tostring(status) .. ")")
  end
  if string.find(lower, "notlogged", 1, true)
    or string.find(lower, "password", 1, true)
    or string.find(lower, "unauth", 1, true)
  then
    return fail("LoginRequired", label .. " requires login or password (" .. tostring(status) .. ")")
  end
  if string.find(lower, "ratelimit", 1, true) or string.find(lower, "limit", 1, true) then
    return fail("RateLimited", label .. " rate limited (" .. tostring(status) .. ")")
  end
  return fail("Unsupported", label .. " API error: " .. tostring(status))
end

function can_handle(url)
  if not host_is(url, "gofile.io") then
    return false
  end
  return string.match(url, "/d/[%w_%-]+") ~= nil
    or string.match(url, "[?&]c=[%w_%-]+") ~= nil
end

function resolve(url, ctx)
  local content_id = string.match(url, "/d/([%w_%-]+)") or string.match(url, "[?&]c=([%w_%-]+)")
  if not content_id then
    return fail("Unsupported", "unsupported gofile link")
  end

  -- Step 1: obtain an ephemeral guest token.
  local ok_account, account_resp = pcall(ctx.http_post, API .. "/accounts", "", {
    ["Content-Type"] = "application/json",
    ["Accept"] = "application/json",
    ["Referer"] = WEB .. "/",
    ["Origin"] = WEB,
  })
  if not ok_account then
    return fail("Offline", "gofile guest account request failed: " .. tostring(account_resp))
  end
  local account_failure = map_status("gofile", account_resp)
  if account_failure then
    return account_failure
  end
  local ok_account_json, account_json = pcall(ctx.json_decode, account_resp.body)
  if not ok_account_json or type(account_json) ~= "table" then
    return fail("Offline", "gofile returned invalid account JSON")
  end
  local account_status_failure = map_payload_status("gofile", account_json.status)
  if account_status_failure then
    return account_status_failure
  end
  local token = nil
  if type(account_json.data) == "table" then
    token = account_json.data.token
  end
  if type(token) ~= "string" or token == "" then
    token = account_json.token
  end
  if type(token) ~= "string" or token == "" then
    return fail("Offline", "gofile did not return a guest token")
  end

  local headers = {
    ["Authorization"] = "Bearer " .. token,
    ["Cookie"] = "accountToken=" .. token,
    ["X-Website-Token"] = WEBSITE_TOKEN,
    ["Accept"] = "application/json",
    ["Referer"] = WEB .. "/",
  }

  -- Step 2: fetch the root content object.
  local ok_root, root_resp = pcall(
    ctx.http_get,
    API .. "/contents/" .. content_id .. "?wt=" .. WEBSITE_TOKEN,
    headers
  )
  if not ok_root then
    return fail("Offline", "gofile contents request failed: " .. tostring(root_resp))
  end
  local root_failure = map_status("gofile", root_resp)
  if root_failure then
    return root_failure
  end
  local ok_root_json, root_json = pcall(ctx.json_decode, root_resp.body)
  if not ok_root_json or type(root_json) ~= "table" then
    return fail("Offline", "gofile returned invalid contents JSON")
  end
  local root_status_failure = map_payload_status("gofile", root_json.status)
  if root_status_failure then
    return root_status_failure
  end
  local root = root_json.data
  if type(root) ~= "table" then
    return fail("Offline", "gofile contents response is missing data")
  end

  local items = {}
  local truncated = false

  local function add_file(node, group)
    if #items >= MAX_ITEMS then
      truncated = true
      return
    end
    local link = node.link
    if type(link) ~= "string" or link == "" then
      link = node.directLink
    end
    if type(link) ~= "string" or link == "" then
      return
    end
    local name = node.name
    if type(name) ~= "string" or name == "" then
      name = "gofile_" .. tostring(node.id or "file")
    end
    local item = {
      filename = name,
      url = link,
      headers = {
        ["Referer"] = WEB .. "/",
        ["Cookie"] = "accountToken=" .. token,
      },
    }
    if type(node.size) == "number" and node.size >= 0 then
      item.size = math.floor(node.size)
    end
    if group and group ~= "" then
      item.group = group
    end
    table.insert(items, item)
  end

  local walk

  local function walk_children(node, group, depth)
    local children = node.children
    if type(children) ~= "table" then
      return
    end
    -- Sort keys so directory traversal order is deterministic across runs.
    local keys = {}
    for key in pairs(children) do
      table.insert(keys, key)
    end
    table.sort(keys, function(a, b)
      return tostring(a) < tostring(b)
    end)
    for _, key in ipairs(keys) do
      walk(children[key], group, depth)
    end
  end

  walk = function(node, group, depth)
    if type(node) ~= "table" or #items >= MAX_ITEMS then
      if #items >= MAX_ITEMS then
        truncated = true
      end
      return
    end
    local node_type = node.type
    if node_type == "file" then
      add_file(node, group)
      return
    end
    if node_type == "folder" then
      local folder_name = node.name
      if type(folder_name) ~= "string" or folder_name == "" then
        folder_name = group
      end
      local children = node.children
      local has_children = false
      if type(children) == "table" then
        for _ in pairs(children) do
          has_children = true
          break
        end
      end
      if has_children then
        walk_children(node, folder_name, depth)
        return
      end
      if depth >= MAX_FOLDER_DEPTH or type(node.id) ~= "string" or node.id == "" then
        return
      end
      local ok_child, child_resp = pcall(
        ctx.http_get,
        API .. "/contents/" .. node.id .. "?wt=" .. WEBSITE_TOKEN,
        headers
      )
      if not ok_child or child_resp.status < 200 or child_resp.status >= 300 then
        return
      end
      local ok_child_json, child_json = pcall(ctx.json_decode, child_resp.body)
      if not ok_child_json or type(child_json) ~= "table" or type(child_json.data) ~= "table" then
        return
      end
      walk(child_json.data, folder_name, depth + 1)
      return
    end
    walk_children(node, group, depth)
  end

  walk(root, nil, 0)

  if #items == 0 then
    return fail("Unsupported", "gofile link has no downloadable files")
  end
  local message = nil
  if truncated then
    message = "gofile folder was truncated to " .. tostring(MAX_ITEMS) .. " files"
  end
  return { ok = true, items = items, message = message }
end
