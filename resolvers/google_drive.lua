meta = {
  id = "google_drive",
  version = "0.1.0",
  domains = { "drive.google.com" },
}

function can_handle(url)
  return false
end

function resolve(url, ctx)
  return { ok = false, error = "Unsupported", message = "resolver stub" }
end
