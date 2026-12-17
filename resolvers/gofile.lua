meta = {
  id = "gofile",
  version = "0.1.0",
  domains = { "gofile.io" },
}

function can_handle(url)
  return false
end

function resolve(url, ctx)
  return { ok = false, error = "Unsupported", message = "resolver stub" }
end
