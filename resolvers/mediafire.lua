meta = {
  id = "mediafire",
  version = "0.1.0",
  domains = { "mediafire.com" },
}

function can_handle(url)
  return false
end

function resolve(url, ctx)
  return { ok = false, error = "Unsupported", message = "resolver stub" }
end
