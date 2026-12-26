# Finds the transfers of every family again. Started by ./reference matches, in a database of its own.
abort "refusing to run outside the reference app" unless ENV["DB_HOST"] == "db" && ENV["POSTGRES_DB"] == "matches"

Family.find_each(&:auto_match_transfers!)
puts "matched #{Transfer.count} transfers"
