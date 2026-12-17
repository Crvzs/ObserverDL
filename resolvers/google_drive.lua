-- Google Drive public ("Anyone with the link") file resolver.
-- Parses the view page for title and virus-scan confirmation form tokens; never downloads file bytes.

local BASE = "https://drive.google.com"

meta = {
  id = "google_drive",
  version = "1.0.0",
  domains = { "drive.google.com" },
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

local function contains_lower(haystack, needle)
  return string.find(string.lower(haystack), needle, 1, true) ~= nil
end

local function url_encode(text)
  if type(text) ~= "string" then
    return ""
  end
  return (string.gsub(text, "([^%w%-_%.~])", function(ch)
    return string.format("%%%02X", string.byte(ch))
  end))
end

local function extract_file_id(url)
  return string.match(url, "/file/d/([%w_%-]+)")
    or string.match(url, "[?&]id=([%w_%-]+)")
end

function can_handle(url)
  if not host_is(url, "drive.google.com") then
    return false
  end
  local id = extract_file_id(url)
  if not id then
    return false
  end
  if string.find(url, "/file/d/", 1, true) then
    return true
  end
  local lower = string.lower(url)
  if string.find(lower, "/open", 1, true) or string.find(lower, "/uc", 1, true) then
    return true
  end
  return false
end

function resolve(url, ctx)
  local file_id = extract_file_id(url)
  if not file_id then
    return fail("Unsupported", "unsupported Google Drive link")
  end

  local view_url = BASE .. "/file/d/" .. file_id .. "/view"
  local ok, resp = pcall(ctx.http_get, view_url, {
    ["Accept"] = "text/html,application/xhtml+xml",
  })
  if not ok then
    return fail("Offline", "Google Drive request failed: " .. tostring(resp))
  end

  local html = resp.body or ""
  local lower = string.lower(html)
  local is_quota = contains_lower(html, "too many users have viewed or downloaded")
    or contains_lower(html, "quota exceeded")
    or contains_lower(html, "download quota")
    or contains_lower(html, "can't view or download this file at this time")
    or contains_lower(html, "can\u{2019}t view or download this file at this time")

  if resp.status == 429 then
    return fail("RateLimited", "Google Drive rate limit exceeded (HTTP 429)")
  end
  if resp.status == 404 or resp.status == 410 then
    return fail("Offline", "Google Drive file not found (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status == 401 then
    return fail("LoginRequired", "Google Drive requires login (HTTP 401)")
  end
  if resp.status == 403 then
    if is_quota then
      return fail("RateLimited", "Google Drive download quota exceeded")
    end
    if contains_lower(html, "request access") or contains_lower(html, "you need access") then
      return fail("LoginRequired", "Google Drive file is not publicly shared")
    end
    return fail("LoginRequired", "Google Drive denied access (HTTP 403)")
  end
  if resp.status < 200 or resp.status >= 300 then
    return fail("Offline", "Google Drive returned HTTP " .. tostring(resp.status))
  end

  if is_quota then
    return fail("RateLimited", "Google Drive download quota exceeded")
  end
  if contains_lower(html, "our systems have detected unusual traffic")
    or (contains_lower(html, "recaptcha") and contains_lower(html, "unusual traffic"))
  then
    return fail("CaptchaRequired", "Google Drive presented an anti-bot challenge")
  end
  if contains_lower(html, "request access") or contains_lower(html, "you need access") then
    return fail("LoginRequired", "Google Drive file is not publicly shared")
  end

  local filename = nil
  local title_nodes = ctx.html_select(html, "title")
  if title_nodes and title_nodes[1] and type(title_nodes[1].text) == "string" then
    local title = string.gsub(title_nodes[1].text, "%s*%-%s*Google Drive%s*$", "")
    title = string.gsub(title, "%s+", " ")
    title = string.match(title, "^%s*(.-)%s*$") or title
    if title ~= "" and not contains_lower(title, "google drive") then
      filename = title
    end
  end
  if not filename then
    local meta_nodes = ctx.html_select(html, "meta[property='og:title']")
    if meta_nodes and meta_nodes[1] and meta_nodes[1].attrs and meta_nodes[1].attrs.content then
      local content = string.match(meta_nodes[1].attrs.content, "^%s*(.-)%s*$") or ""
      if content ~= "" then
        filename = content
      end
    end
  end
  if not filename then
    filename = "drive_" .. file_id
  end

  local confirm = nil
  local uuid = nil
  local at = nil
  local inputs = ctx.html_select(html, "form#download-form input")
  if inputs then
    for _, node in ipairs(inputs) do
      local attrs = node.attrs or {}
      local name = attrs.name
      local value = attrs.value or ""
      if name == "confirm" then
        confirm = value
      elseif name == "uuid" then
        uuid = value
      elseif name == "at" then
        at = value
      end
    end
  end

  local query = "export=download&id=" .. url_encode(file_id)
  if confirm and confirm ~= "" then
    query = query .. "&confirm=" .. url_encode(confirm)
  end
  if uuid and uuid ~= "" then
    query = query .. "&uuid=" .. url_encode(uuid)
  end
  if at and at ~= "" then
    query = query .. "&at=" .. url_encode(at)
  end

  local item = {
    filename = filename,
    url = BASE .. "/uc?" .. query,
    headers = { ["Referer"] = BASE .. "/" },
  }
  return { ok = true, items = { item } }
end
