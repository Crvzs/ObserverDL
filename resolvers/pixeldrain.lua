-- Pixeldrain public file and album resolver.
-- Uses Pixeldrain's public JSON API; direct file URLs support HTTP Range requests.

local BASE = "https://pixeldrain.com"

meta = {
  id = "pixeldrain",
  version = "1.0.0",
  domains = { "pixeldrain.com" },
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

local function map_status(resp)
  if resp.status == 429 then
    return fail("RateLimited", "pixeldrain rate limit exceeded (HTTP 429)")
  end
  if resp.status == 401 or resp.status == 403 then
    return fail("LoginRequired", "pixeldrain requires authentication (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status == 404 or resp.status == 410 then
    return fail("Offline", "pixeldrain file not found (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status < 200 or resp.status >= 300 then
    return fail("Offline", "pixeldrain returned HTTP " .. tostring(resp.status))
  end
  return nil
end

local function item_from_file(file_id, name, size)
  if type(name) ~= "string" or name == "" then
    name = "pixeldrain_" .. file_id
  end
  local item = {
    filename = name,
    url = BASE .. "/api/file/" .. file_id .. "?download",
    headers = { ["Referer"] = BASE .. "/" },
  }
  if type(size) == "number" and size >= 0 then
    item.size = math.floor(size)
  end
  return item
end

function can_handle(url)
  if not host_is(url, "pixeldrain.com") then
    return false
  end
  local path = string.match(url, "^%a+://[^/]+([^?#]*)") or ""
  return string.match(path, "^/u/[%w_%-]+/?$") ~= nil
    or string.match(path, "^/l/[%w_%-]+/?$") ~= nil
end

function resolve(url, ctx)
  local path = string.match(url, "^%a+://[^/]+([^?#]*)") or ""
  local file_id = string.match(path, "^/u/([%w_%-]+)")
  local list_id = string.match(path, "^/l/([%w_%-]+)")
  if not file_id and not list_id then
    return fail("Unsupported", "unsupported pixeldrain link")
  end

  if file_id then
    local ok, resp = pcall(ctx.http_get, BASE .. "/api/file/" .. file_id .. "/info", {
      ["Accept"] = "application/json",
    })
    if not ok then
      return fail("Offline", "pixeldrain request failed: " .. tostring(resp))
    end
    local status_failure = map_status(resp)
    if status_failure then
      return status_failure
    end
    local ok_decode, info = pcall(ctx.json_decode, resp.body)
    if not ok_decode or type(info) ~= "table" then
      return fail("Offline", "pixeldrain returned invalid JSON")
    end
    return { ok = true, items = { item_from_file(file_id, info.name, info.size) } }
  end

  local ok, resp = pcall(ctx.http_get, BASE .. "/api/list/" .. list_id, {
    ["Accept"] = "application/json",
  })
  if not ok then
    return fail("Offline", "pixeldrain request failed: " .. tostring(resp))
  end
  local status_failure = map_status(resp)
  if status_failure then
    return status_failure
  end
  local ok_decode, payload = pcall(ctx.json_decode, resp.body)
  if not ok_decode or type(payload) ~= "table" then
    return fail("Offline", "pixeldrain returned invalid JSON")
  end
  local files = payload.files
  if type(files) ~= "table" or #files == 0 then
    return fail("Unsupported", "pixeldrain list contains no files")
  end

  local group = nil
  if type(payload.title) == "string" and payload.title ~= "" then
    group = payload.title
  end

  local items = {}
  for _, file in ipairs(files) do
    if type(file) == "table" and type(file.id) == "string" and file.id ~= "" then
      local item = item_from_file(file.id, file.name, file.size)
      if group then
        item.group = group
      end
      table.insert(items, item)
    end
  end
  if #items == 0 then
    return fail("Unsupported", "pixeldrain list has no downloadable files")
  end
  return { ok = true, items = items }
end
