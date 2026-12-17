-- MediaFire public file-page resolver.
-- Parses the public landing page for the download button, filename, and optional size.

local BASE = "https://www.mediafire.com"

meta = {
  id = "mediafire",
  version = "1.0.0",
  domains = { "mediafire.com" },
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

local function url_decode(text)
  if type(text) ~= "string" then
    return ""
  end
  local decoded = string.gsub(text, "+", " ")
  decoded = string.gsub(decoded, "%%(%x%x)", function(hex)
    local code = tonumber(hex, 16)
    if code then
      return string.char(code)
    end
    return ""
  end)
  return decoded
end

local function parse_size(text)
  if type(text) ~= "string" then
    return nil
  end
  local num, unit = string.match(text, "([%d]+[%.%d]*)%s*([KMGTP]?i?B)")
  if not num then
    return nil
  end
  local value = tonumber(num)
  if not value then
    return nil
  end
  local u = string.upper(unit)
  local mult = 1
  if u == "KB" or u == "KIB" then
    mult = 1024
  elseif u == "MB" or u == "MIB" then
    mult = 1024 * 1024
  elseif u == "GB" or u == "GIB" then
    mult = 1024 * 1024 * 1024
  elseif u == "TB" or u == "TIB" then
    mult = 1024 * 1024 * 1024 * 1024
  end
  return math.floor(value * mult + 0.5)
end

local function contains_lower(haystack, needle)
  return string.find(string.lower(haystack), needle, 1, true) ~= nil
end

function can_handle(url)
  if not host_is(url, "mediafire.com") then
    return false
  end
  local lower = string.lower(url)
  if string.find(lower, "mediafire.com/file/", 1, true) then
    return true
  end
  if string.find(lower, "mediafire.com/download/", 1, true) then
    return true
  end
  local host_and_path = string.match(lower, "^%a+://[^?#]+")
  if host_and_path and string.match(host_and_path, "mediafire%.com/?$") and string.match(lower, "%?[%w]+") then
    return true
  end
  return false
end

function resolve(url, ctx)
  local ok, resp = pcall(ctx.http_get, url, {
    ["Accept"] = "text/html,application/xhtml+xml",
    ["Referer"] = BASE .. "/",
  })
  if not ok then
    return fail("Offline", "mediafire request failed: " .. tostring(resp))
  end
  if resp.status == 429 then
    return fail("RateLimited", "mediafire rate limit exceeded (HTTP 429)")
  end
  if resp.status == 401 or resp.status == 403 then
    return fail("LoginRequired", "mediafire requires authentication (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status == 404 or resp.status == 410 then
    return fail("Offline", "mediafire file not found (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status < 200 or resp.status >= 300 then
    return fail("Offline", "mediafire returned HTTP " .. tostring(resp.status))
  end

  local html = resp.body or ""
  local buttons = ctx.html_select(html, "a#downloadButton")
  local direct_url = nil
  if buttons and buttons[1] then
    direct_url = buttons[1].attrs.href
  end
  if type(direct_url) ~= "string" or direct_url == "" then
    local caps = ctx.regex_captures('id="downloadButton"[^>]*href="([^"]+)"', html)
    if caps and caps[1] and caps[1][2] then
      direct_url = caps[1][2]
    end
  end
  if type(direct_url) ~= "string" or direct_url == "" then
    local caps = ctx.regex_captures('href="(https?://download[^"]+)"', html)
    if caps and caps[1] and caps[1][2] then
      direct_url = caps[1][2]
    end
  end

  if type(direct_url) ~= "string" or direct_url == "" then
    if contains_lower(html, "captcha") or contains_lower(html, "recaptcha") or contains_lower(html, "hcaptcha") then
      return fail("CaptchaRequired", "mediafire presented an anti-bot challenge")
    end
    if contains_lower(html, "sign in") and contains_lower(html, "password") and not contains_lower(html, "download") then
      return fail("LoginRequired", "mediafire requires login for this file")
    end
    if contains_lower(html, "file removed")
      or contains_lower(html, "no longer available")
      or contains_lower(html, "invalid or deleted")
      or contains_lower(html, "file not found")
    then
      return fail("Offline", "mediafire file is removed or unavailable")
    end
    return fail("Unsupported", "mediafire page did not expose a download link")
  end

  -- Resolve protocol-relative links against the MediaFire origin.
  if string.sub(direct_url, 1, 2) == "//" then
    direct_url = "https:" .. direct_url
  elseif string.sub(direct_url, 1, 1) == "/" then
    direct_url = BASE .. direct_url
  end

  local filename = nil
  local name_nodes = ctx.html_select(html, "div.filename")
  if name_nodes and name_nodes[1] and type(name_nodes[1].text) == "string" and name_nodes[1].text ~= "" then
    filename = name_nodes[1].text
  end
  if not filename then
    local title_nodes = ctx.html_select(html, "title")
    if title_nodes and title_nodes[1] and type(title_nodes[1].text) == "string" then
      local title = string.gsub(title_nodes[1].text, "%s*%-%s*MediaFire%s*$", "")
      title = string.gsub(title, "%s*|%s*MediaFire%s*$", "")
      if title ~= "" then
        filename = title
      end
    end
  end
  if not filename then
    local raw_name = string.match(url, "/file/[^/]+/([^/?#]+)")
    if raw_name and raw_name ~= "" then
      filename = url_decode(raw_name)
    end
  end
  if not filename then
    local key = string.match(url, "/file/([^/]+)") or string.match(url, "[?&]?([%w]+)$") or "file"
    filename = "mediafire_" .. key
  end

  local size = nil
  local size_nodes = ctx.html_select(html, "span.file-size")
  if (not size_nodes or not size_nodes[1]) then
    size_nodes = ctx.html_select(html, "div.file-size")
  end
  if size_nodes and size_nodes[1] then
    size = parse_size(size_nodes[1].text)
  end

  local item = {
    filename = filename,
    url = direct_url,
    headers = { ["Referer"] = BASE .. "/" },
  }
  if size then
    item.size = size
  end
  return { ok = true, items = { item } }
end
