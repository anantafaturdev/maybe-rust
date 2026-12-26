# What the lookup functions of the chat return in the Rails app, for the demo data. Printed as JSON.
#   docker exec -i -e POSTGRES_DB=input_demo -e CLOCK_OFFSET=0 maybe-reference-web bin/rails runner - \
#     < assistant_results.rb | grep "^\[{" > ~/maybe-reference/demo/assistant.json
# Only reads.
ActiveRecord::Base.connection.execute("SET default_transaction_read_only = on")
Rails.cache = ActiveSupport::Cache::NullStore.new

QUESTIONS = [
  [ "get_accounts", {} ],
  [ "get_balance_sheet", {} ],
  [ "get_income_statement", { "start_date" => "2026-01-01", "end_date" => "2026-12-26" } ],
  [ "get_income_statement", { "start_date" => "2025-03-15", "end_date" => "2025-04-14" } ],
  [ "get_transactions", { "page" => 1, "order" => "desc" } ],
  [ "get_transactions", { "page" => 3, "order" => "asc" } ],
  [ "get_transactions", { "page" => 1, "order" => "desc", "start_date" => "2026-11-01", "end_date" => "2026-11-30", "amount" => "100", "amount_operator" => "less" } ],
  [ "get_transactions", { "page" => 1, "order" => "desc", "search" => "a", "categories" => [ "Uncategorized" ] } ]
]

functions = Assistant.const_get(:Function)
classes = [ functions::GetAccounts, functions::GetBalanceSheet, functions::GetIncomeStatement, functions::GetTransactions ]
results = User.where(email: %w[user@maybe.local idr@maybe.local]).order(:email).map do |user|
  Current.session = Session.new(user: user)
  answers = QUESTIONS.map do |name, arguments|
    function = classes.find { |c| c.name == name }.new(user)
    { name: name, arguments: arguments, answer: function.call(arguments) }
  end
  { family: user.family_id, answers: answers }
end
puts results.to_json
