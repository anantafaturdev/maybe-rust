# Makes a copy of live data usable for tests: known password, no two-factor login, no sessions.
# Runs only against the reference database.
abort "refusing to run outside the reference app" unless ENV["DB_HOST"] == "db" && ENV["POSTGRES_USER"] == "reference"

User.find_each do |user|
  user.update_columns(
    password_digest: BCrypt::Password.create("password").to_s,
    otp_required: false, otp_secret: nil, otp_backup_codes: []
  )
end
Session.delete_all

puts "copy ready: #{User.count} user(s), #{Entry.count} entries"
