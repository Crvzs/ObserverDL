meta = {
  id = "1fichier",
  version = "0.1.0",
  domains = { "1fichier.com" },
}

function can_handle(url)
  return false
end

function resolve(url, ctx)
  return { ok = false, error = "Unsupported", message = "resolver stub" }
end
