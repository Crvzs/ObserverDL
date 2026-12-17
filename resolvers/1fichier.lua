-- 1Fichier public anonymous file resolver.
-- Parses the landing form, submits it, and extracts the final direct download URL.

local BASE = "https://1fichier.com"

meta = {
  id = "1fichier",
  version = "1.0.0",
  domains = { "1fichier.com" },
}

local function extract_host(url)
  local host = string.match(url, "^%a+://([^/?#]+)")
  if not host then
    return nil
  end
  host = string.lower(host)
  return (string.gsub(host, ":%d+$", ""))
end

local function host_is(url, domain)
  local host = extract_host(url)
  if not host then
    return false
  end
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

local function map_status(resp)
  if resp.status == 429 then
    return fail("RateLimited", "1fichier rate limit exceeded (HTTP 429)")
  end
  if resp.status == 401 or resp.status == 403 then
    return fail("LoginRequired", "1fichier requires authentication (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status == 404 or resp.status == 410 then
    return fail("Offline", "1fichier file not found (HTTP " .. tostring(resp.status) .. ")")
  end
  if resp.status < 200 or resp.status >= 300 then
    return fail("Offline", "1fichier returned HTTP " .. tostring(resp.status))
  end
  return nil
end

local function check_page_failure(html)
  if contains_lower(html, "captcha") or contains_lower(html, "g-recaptcha") or contains_lower(html, "h-captcha") then
    return fail("CaptchaRequired", "1fichier presented an anti-bot challenge")
  end
  if contains_lower(html, "this file does not exist")
    or contains_lower(html, "file was deleted")
    or contains_lower(html, "file not found")
    or contains_lower(html, "no such file")
  then
    return fail("Offline", "1fichier file does not exist or was removed")
  end
  local lower = string.lower(html)
  if string.find(lower, "must wait", 1, true)
    or string.find(lower, "too many downloads", 1, true)
    or string.find(lower, "quota", 1, true)
    or string.find(lower, "download limit", 1, true)
  then
    return fail("RateLimited", "1fichier anonymous download limit reached")
  end
  return nil
end

local function origin_of(url)
  local origin = string.match(url, "^(%a+://[^/?#]+)")
  if origin then
    return origin
  end
  return BASE
end

function can_handle(url)
  if not host_is(url, "1fichier.com") then
    return false
  end
  local path = string.match(url, "^%a+://[^/]+([^?#]*)") or ""
  if string.match(path, "^/file/[%w_%-]+/?$") then
    return true
  end
  if (path == "/" or path == "") and string.match(url, "[?&]?[%w_%-]+=") == nil then
    return string.match(url, "^%a+://[^/?#]+/?%?[%w_%-]+") ~= nil
  end
  return false
end

function resolve(url, ctx)
  local ok, resp = pcall(ctx.http_get, url, {
    ["Accept"] = "text/html,application/xhtml+xml",
    ["Referer"] = BASE .. "/",
  })
  if not ok then
    return fail("Offline", "1fichier request failed: " .. tostring(resp))
  end
  local status_failure = map_status(resp)
  if status_failure then
    return status_failure
  end
  local html = resp.body or ""
  local page_failure = check_page_failure(html)
  if page_failure then
    return page_failure
  end

  -- Parse the first form that carries hidden inputs.
  local forms = ctx.html_select(html, "form")
  local action = BASE .. "/"
  local fields = {}
  local form_found = false
  if forms then
    for _, form in ipairs(forms) do
      local inputs = ctx.html_select(form.html, "input")
      local candidate = {}
      if inputs then
        for _, input in ipairs(inputs) do
          local attrs = input.attrs or {}
          local name = attrs.name
          local input_type = string.lower(attrs.type or "")
          if type(name) == "string" and name ~= "" and input_type ~= "submit" and input_type ~= "button" and input_type ~= "checkbox" then
            table.insert(candidate, { name = name, value = attrs.value or "" })
          end
        end
      end
      if #candidate > 0 then
        fields = candidate
        form_found = true
        local raw_action = form.attrs and form.attrs.action
        if type(raw_action) == "string" and raw_action ~= "" then
          if string.sub(raw_action, 1, 1) == "/" then
            action = BASE .. raw_action
          elseif string.sub(raw_action, 1, 2) == "//" then
            action = "https:" .. raw_action
          elseif string.find(raw_action, "^%a+://") then
            action = raw_action
          else
            action = origin_of(url) .. "/" .. raw_action
          end
        end
        break
      end
    end
  end
  if not form_found then
    return fail("Unsupported", "1fichier page did not contain a download form")
  end

  local payload_parts = {}
  for _, field in ipairs(fields) do
    table.insert(payload_parts, url_encode(field.name) .. "=" .. url_encode(field.value))
  end
  local payload = table.concat(payload_parts, "&")

  local ok_post, post_resp = pcall(ctx.http_post, action, payload, {
    ["Content-Type"] = "application/x-www-form-urlencoded",
    ["Accept"] = "text/html,application/xhtml+xml",
    ["Referer"] = url,
    ["Origin"] = origin_of(url),
  })
  if not ok_post then
    return fail("Offline", "1fichier form submission failed: " .. tostring(post_resp))
  end
  local post_status_failure = map_status(post_resp)
  if post_status_failure then
    return post_status_failure
  end
  local post_html = post_resp.body or ""
  local post_failure = check_page_failure(post_html)
  if post_failure then
    return post_failure
  end

  local direct_url = nil
  local anchors = ctx.html_select(post_html, "a")
  if anchors then
    for _, anchor in ipairs(anchors) do
      local href = anchor.attrs and anchor.attrs.href
      if type(href) == "string" and href ~= "" then
        local absolute = href
        if string.sub(absolute, 1, 2) == "//" then
          absolute = "https:" .. absolute
        elseif string.sub(absolute, 1, 1) == "/" then
          absolute = BASE .. absolute
        end
        local host = extract_host(absolute)
        if host and host ~= "1fichier.com" and host ~= "www.1fichier.com" then
          direct_url = absolute
          local cls = anchor.attrs and anchor.attrs.class or ""
          if contains_lower(cls, "ok") or (type(anchor.text) == "string" and contains_lower(anchor.text, "download")) then
            break
          end
        end
      end
    end
  end
  if not direct_url then
    local caps = ctx.regex_captures('location\\.href\\s*=\\s*["\']([^"\']+)["\']', post_html)
    if caps and caps[1] and caps[1][2] then
      direct_url = caps[1][2]
    end
  end
  if not direct_url then
    local caps = ctx.regex_captures('href="(https?://[^"]+)"', post_html)
    if caps and caps[1] and caps[1][2] then
      direct_url = caps[1][2]
    end
  end
  if not direct_url then
    return fail("Offline", "1fichier did not return a direct download link")
  end

  local filename = nil
  local title_nodes = ctx.html_select(html, "title")
  if title_nodes and title_nodes[1] and type(title_nodes[1].text) == "string" then
    local title = string.gsub(title_nodes[1].text, "%s*%-%s*1fichier%.com%s*$", "")
    title = string.gsub(title, "%s*%-%s*1Fichier%s*$", "")
    title = string.match(title, "^%s*(.-)%s*$") or title
    if title ~= "" then
      filename = title
    end
  end
  if not filename then
    local disposition = post_resp.headers and post_resp.headers["content-disposition"]
    if type(disposition) == "string" then
      filename = string.match(disposition, 'filename="([^"]+)"')
        or string.match(disposition, "filename=([^;]+)")
    end
  end
  if not filename then
    local file_id = string.match(url, "/file/([%w_%-]+)") or string.match(url, "[?&]?([%w_%-]+)$") or "file"
    filename = "1fichier_" .. file_id
  end

  local item = {
    filename = filename,
    url = direct_url,
    headers = {
      ["Referer"] = url,
    },
  }
  return { ok = true, items = { item } }
end
