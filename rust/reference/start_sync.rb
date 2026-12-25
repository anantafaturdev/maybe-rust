# Starts a full sync, like the "Sync all" button, and prints how each family can be opened.
# Started by ./reference capture. Families without an API key get one, in the copy only.
abort "refusing to run outside the reference app" unless ENV["DB_HOST"] == "db" && ENV["POSTGRES_USER"] == "reference"

logins = Family.order(:created_at).filter_map do |family|
  user = family.users.where(role: "admin").order(:created_at).first or next
  key = user.api_keys.active.first
  key ||= user.api_keys.create!(name: "Reference", key: "reference-key-#{family.id}", scopes: [ "read_write" ], source: "web")
  { email: user.email, key: key.plain_key }
end
Family.find_each(&:sync_later)
puts "LOGINS #{logins.to_json}"
