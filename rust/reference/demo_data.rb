# Fills an empty database with invented data, including features the live data does not use.
# Started by ./reference load-demo, in the test environment because Maybe's own generator
# refuses to run in production. Everything random comes from fixed seeds.
#
#   user@maybe.local / password   family in USD: 12 years of data, investments, foreign
#                                 currencies, linked accounts, rules, tags, API key
#   idr@maybe.local  / password   family in IDR: the custom features
abort "refusing to run outside the reference app" unless ENV["DB_HOST"] == "db" && ENV["POSTGRES_USER"] == "reference"

ActiveJob::Base.queue_adapter = :test # recorded, never run: every sync below is started on purpose
ActiveRecord::Base.logger = nil

TODAY = Date.current
RNG = Random.new(1)

def transaction(account, amount, name, date, category: nil, **attributes)
  account.entries.create!(
    amount: amount, name: name, date: date, currency: account.currency,
    entryable: Transaction.new(category: category), **attributes
  )
end

def trade(account, security, qty, price, date, currency: account.currency)
  account.entries.create!(
    name: Trade.build_name(qty.positive? ? "buy" : "sell", qty, security.ticker),
    amount: qty.to_d * price.to_d, date: date, currency: currency,
    entryable: Trade.new(security: security, qty: qty, price: price, currency: currency)
  )
end

# ---------------------------------------------------------------- USD family

Demo::Generator.new(seed: 1).generate_default_data!

usd = Family.find_by!(name: "Demo Family")
admin = usd.users.find_by!(email: "user@maybe.local")
category = ->(name) { usd.categories.find_by!(name: name) }
account = ->(name) { usd.accounts.find_by!(name: name) }

puts "Market data"
# Days 200 to 204 are missing on purpose: charts and totals handle gaps differently.
days = (0..3 * 365).to_a - (200..204).to_a

{ %w[EUR USD] => 1.08, %w[GBP USD] => 1.27, %w[USD EUR] => 0.926, %w[USD GBP] => 0.787, %w[EUR GBP] => 0.85 }.each do |(from, to), base|
  ExchangeRate.insert_all!(days.map do |n|
    { from_currency: from, to_currency: to, date: TODAY - n, rate: (base * (1 + Math.sin(n / 40.0) * 0.06)).round(6) }
  end)
end

vti, vxus, bnd = %w[VTI VXUS BND].map { |ticker| Security.find_by!(ticker: ticker) }
vwce = Security.create!(ticker: "VWCE", name: "Vanguard FTSE All-World", country_code: "DE", exchange_operating_mic: "XETR")

{ vti => [ 250, "USD" ], vxus => [ 60, "USD" ], bnd => [ 72, "USD" ], vwce => [ 120, "EUR" ] }.each do |security, (base, currency)|
  Security::Price.insert_all!(days.map do |n|
    { security_id: security.id, date: TODAY - n, currency: currency, price: (base * (1.2 - n / 3000.0 + Math.sin(n / 25.0) * 0.08)).round(4) }
  end)
end

puts "Investments"
brokerage = usd.accounts.create!(name: "Demo Brokerage", accountable: Investment.new, subtype: "brokerage", balance: 0, currency: "USD")
brokerage.set_opening_anchor_balance(balance: 20_000, date: TODAY - 500)
transaction(brokerage, -5_000, "Deposit", TODAY - 450)
trade(brokerage, vti, 20, 255.5, TODAY - 440)
trade(brokerage, bnd, 50, 70.25, TODAY - 430)
trade(brokerage, vxus, 33.3333, 61.17, TODAY - 420)
trade(brokerage, vwce, 12.5, 118.4, TODAY - 400, currency: "EUR") # priced in another currency
trade(brokerage, vti, 2.75, 262.01, TODAY - 210)
trade(brokerage, bnd, -50, 74.1, TODAY - 100)                     # sold completely
trade(brokerage, vti, -5, 290.99, TODAY - 30)
transaction(brokerage, -18.42, "Dividend", TODAY - 15)
trade(brokerage, vti, 1, 301, TODAY)

puts "Linked accounts"
# Linked accounts are calculated backwards from the balance the bank reports today.
item = usd.plaid_items.create!(name: "Demo Bank", plaid_id: "demo-item", access_token: "demo", institution_url: "https://www.bank.example.com")
linked = lambda do |name, type, subtype, accountable, balance|
  plaid_account = item.plaid_accounts.create!(plaid_id: "demo-#{subtype}", plaid_type: type, plaid_subtype: subtype, name: name, currency: "USD", current_balance: balance)
  usd.accounts.create!(name: name, plaid_account: plaid_account, accountable: accountable, subtype: subtype, balance: balance, currency: "USD")
      .tap { |a| a.set_current_balance(balance) }
end

linked_checking = linked.("Linked Checking", "depository", "checking", Depository.new, 4_321.09)
60.times { |i| transaction(linked_checking, (RNG.rand(5.0..120.0)).round(2), "Card payment #{i + 1}", TODAY - i * 3, category: category.("Shopping"), plaid_id: "demo-t#{i}") }
6.times { |i| transaction(linked_checking, -2_400, "Payroll", TODAY - 10 - i * 30, category: category.("Salary"), plaid_id: "demo-p#{i}") }

linked_card = linked.("Linked Card", "credit", "credit_card", CreditCard.new(available_credit: 8_000, minimum_payment: 35, apr: 21.99), 812.55)
25.times { |i| transaction(linked_card, (RNG.rand(3.0..80.0)).round(2), "Restaurant #{i + 1}", TODAY - i * 4, category: category.("Restaurants"), plaid_id: "demo-c#{i}") }

linked_ira = linked.("Linked IRA", "investment", "ira", Investment.new, 15_000)
trade(linked_ira, vti, 10, 240, TODAY - 300)
trade(linked_ira, vxus, 40, 58.5, TODAY - 200)
trade(linked_ira, vti, -2, 281.3, TODAY - 50)
{ vti => [ 22, 300.5 ], vxus => [ 90, 71.25 ] }.each do |security, (qty, price)| # what the broker reports today
  linked_ira.holdings.create!(security: security, date: TODAY, qty: qty, price: price, amount: qty * price, currency: "USD")
end

puts "Other accounts"
house = account.("Primary Residence")
house.accountable.update!(year_built: 1998, area_value: 1850, address: Address.new(line1: "1 Example Street", locality: "Springfield", region: "IL", country: "US", postal_code: "62701"))
account.("Home Mortgage").accountable.update!(rate_type: "fixed", interest_rate: 5.25, term_months: 360)
account.("2016 Honda Accord").accountable.update!(make: "Honda", model: "Accord", year: 2016, mileage_value: 82_000)
usd.accounts.create!(name: "Closed Savings", accountable: Depository.new, balance: 100, currency: "USD", status: "disabled").set_opening_anchor_balance(balance: 100, date: TODAY - 200)

puts "Tags, merchants, rules"
tags = %w[Vacation Work Reimbursable Family].map { |name| usd.tags.create!(name: name) }
merchants = [ "Corner Market", "City Transit", "Book Barn" ].map { |name| usd.merchants.create!(name: name) }
ProviderMerchant.create!(name: "Streamline", source: "synth", website_url: "streamline.example.com")

recent = usd.transactions.joins(:entry).where(entries: { date: (TODAY - 120)..TODAY }).order("entries.date DESC, entries.name, entries.amount, entries.id")
recent.where.not(category_id: nil).limit(240).to_a.each_with_index do |t, i|
  t.tags << tags[i % 4] if (i % 3).zero?
  t.tags << tags[(i + 1) % 4] if (i % 9).zero?
  t.update!(merchant: merchants[i % 3]) if (i % 4).zero?
  t.entry.update!(notes: "Note #{i}") if (i % 25).zero?
  t.entry.update!(excluded: true) if i % 40 == 39
end

checking = account.("Chase Premier Checking")
transaction(checking, 25.5, "Museum Berlin", TODAY - 20, category: category.("Travel"), currency: "EUR")
transaction(checking, 1_234_567.89, "Large amount, with \"quotes\" & <symbols>", TODAY - 700, category: category.("Miscellaneous"), excluded: true)
transaction(checking, -1_234_567.89, "Large amount returned", TODAY - 699, category: category.("Miscellaneous"), excluded: true)
transaction(checking, 9.99, "Café Zoë ☕ 100% _organic_", TODAY - 5)

rules = [
  { name: "Museums", conditions: [ [ "transaction_name", "like", "museum" ] ], actions: [ [ "set_transaction_tags", tags[0].id ] ] },
  { name: nil, conditions: [ [ "transaction_name", "like", "card payment" ], [ "transaction_amount", ">", "100" ] ], actions: [ [ "set_transaction_category", category.("Travel").id ], [ "set_transaction_name", "Large card payment" ] ] }
]
rules.each do |rule|
  usd.rules.create!(
    name: rule[:name], resource_type: "transaction", active: true, effective_date: TODAY - 365,
    conditions: rule[:conditions].map { |type, operator, value| Rule::Condition.new(condition_type: type, operator: operator, value: value) },
    actions: rule[:actions].map { |type, value| Rule::Action.new(action_type: type, value: value) }
  )
end
either = Rule::Condition.new(condition_type: "compound", operator: "or", sub_conditions: [
  Rule::Condition.new(condition_type: "transaction_name", operator: "like", value: "café"),
  Rule::Condition.new(condition_type: "transaction_name", operator: "=", value: "Restaurant 3")
])
usd.rules.create!(name: "Either name", resource_type: "transaction", active: true, conditions: [ either ], actions: [ Rule::Action.new(action_type: "set_transaction_merchant", value: merchants[0].id) ])
usd.rules.each(&:apply)

puts "Budgets, import, chat, access"
(1..3).each do |n|
  budget = Budget.find_or_bootstrap(usd, start_date: (TODAY << n).beginning_of_month)
  budget.update!(budgeted_spending: 9_000 + n * 250, expected_income: 17_000)
  budget.budget_categories.each { |bc| bc.update!(budgeted_spending: bc.subcategory? ? 200 : 600) }
end

import = usd.imports.create!(
  type: "TransactionImport", date_format: "%m/%d/%Y", raw_file_str: <<~CSV,
    date,amount,name,category,tags,account,notes
    11/03/2026,-45.99,Imported groceries,Groceries,Family,Chase Premier Checking,From a file
    11/04/2026,1500.00,Imported income,Salary,,Chase Premier Checking,
    11/05/2026,-12.50,Imported coffee,Imported Category,Imported Tag,Chase Premier Checking,
  CSV
  date_col_label: "date", amount_col_label: "amount", name_col_label: "name", category_col_label: "category",
  tags_col_label: "tags", account_col_label: "account", notes_col_label: "notes"
)
import.generate_rows_from_csv
import.reload.sync_mappings
import.mappings.accounts.each { |m| m.update!(mappable: checking, create_when_empty: false) }
import.reload.publish
abort "import failed: #{import.error}" unless import.complete?

chat = admin.chats.create!(title: "How much did I spend on food?")
at = Time.current - 1.hour
question = chat.messages.create!(type: "UserMessage", content: "How much did I spend on food?", ai_model: "fake-model", created_at: at)
answer = chat.messages.create!(type: "AssistantMessage", content: "You spent **$512.30** on food this month.\n\n- Groceries: $301.10\n- Restaurants: $211.20", ai_model: "fake-model", created_at: at + 5)
answer.tool_calls.create!(type: "ToolCall::Function", provider_id: "demo-1", provider_call_id: "demo-1", function_name: "get_income_statement", function_arguments: {}, function_result: { ok: true })
admin.update!(ai_enabled: true, last_viewed_chat: chat)

admin.api_keys.create!(name: "Demo key", key: "demo-key-usd", scopes: [ "read_write" ], source: "web")
usd.users.find_by!(role: "member").api_keys.create!(name: "Read only", key: "demo-key-usd-read", scopes: [ "read" ], source: "web")
usd.invitations.create!(email: "invited@example.com", role: "member", inviter: admin)

# ---------------------------------------------------------------- IDR family

puts "IDR family"
idr = Family.create!(name: "Keluarga Demo", currency: "IDR", locale: "en", country: "ID", timezone: "Asia/Jakarta", date_format: "%d/%m/%Y")
sari = idr.users.create!(email: "idr@maybe.local", password: "password", first_name: "Sari", last_name: "Demo", role: "admin", onboarded_at: Time.current, ai_enabled: true)

food, transport, home, fun = [ [ "Makanan", "#eb5429", "utensils" ], [ "Transportasi", "#df4e92", "bus" ], [ "Rumah", "#db5a54", "house" ], [ "Hiburan", "#805dee", "drama" ] ].map do |name, color, icon|
  idr.categories.create!(name: name, color: color, lucide_icon: icon, classification: "expense")
end
lunch = idr.categories.create!(name: "Makan siang", parent: food, color: food.color, lucide_icon: "utensils", classification: "expense")
salary = idr.categories.create!(name: "Gaji", color: "#4da568", lucide_icon: "circle-dollar-sign", classification: "income")

bank = idr.accounts.create_and_sync(name: "Bank Utama", accountable_type: "Depository", balance: 25_000_000, currency: "IDR", subtype: "checking")
wallet = idr.accounts.create_and_sync(name: "Dompet Digital", accountable_type: "Depository", balance: 750_000, currency: "IDR")
card = idr.accounts.create_and_sync(name: "Kartu Kredit", accountable_type: "CreditCard", balance: 1_250_000, currency: "IDR")
idr.accounts.create_and_sync(name: "Bitcoin", accountable_type: "Crypto", balance: 80_000_000, currency: "IDR", accountable_attributes: { bitcoin_amount: "0.05" })
idr.accounts.create_and_sync(name: "ETF Teknologi", accountable_type: "Etf", balance: 120_040_000, currency: "IDR", accountable_attributes: { symbol: "VGT", shares: "10" })

(0..420).each do |n|
  date = TODAY - n
  transaction(wallet, RNG.rand(15..60) * 1_000, "Warung #{%w[Melati Mawar Anggrek][n % 3]}", date, category: lunch)
  transaction(wallet, RNG.rand(8..45) * 500, "Ojek", date, category: transport) if n % 2 == 1
  transaction(card, RNG.rand(50..400) * 1_000, "Belanja daring", date, category: [ home, fun, nil ][n % 9 / 3]) if (n % 5).zero?
  transaction(bank, -12_500_000, "Gaji bulanan", date, category: salary) if date.day == 25
  if date.day == 1
    transaction(bank, 2_750_000, "Sewa rumah", date, category: home)
    Transfer::Creator.new(family: idr, source_account_id: bank.id, destination_account_id: wallet.id, date: date, amount: 2_000_000).create
  end
  Transfer::Creator.new(family: idr, source_account_id: bank.id, destination_account_id: card.id, date: date, amount: 1_800_000).create if date.day == 20
end

# One day in a hand-made order, and one with the default order.
[ "Kopi pagi", "Makan siang tim", "Parkir", "Tiket bioskop" ].each_with_index do |name, i|
  transaction(bank, [ 24_400, 85_000, 5_000, 50_000.5 ][i], name, TODAY - 2, category: [ food, lunch, transport, fun ][i], manual_position: [ 2, 0, 3, 1 ][i])
  transaction(bank, [ 24_400, 85_000, 5_000, 50_000 ][i], "#{name} lagi", TODAY - 3, category: food)
end

emails = idr.entries.where(name: "Belanja daring").order(date: :desc).limit(5).map.with_index do |entry, i|
  GmailMessage.create!(message_id: "demo-#{i}@example.com", subject: "Payment received", sender: "bank@example.com", status: "imported", entry: entry, parsed_data: { amount: entry.amount.to_i })
end
GmailMessage.create!(message_id: "demo-skipped@example.com", subject: "Promotion", sender: "bank@example.com", status: "skipped")

idr.rules.create!(name: "Ojek", resource_type: "transaction", active: true,
  conditions: [ Rule::Condition.new(condition_type: "transaction_name", operator: "like", value: "ojek") ],
  actions: [ Rule::Action.new(action_type: "set_transaction_category", value: transport.id) ])
budget = Budget.find_or_bootstrap(idr, start_date: TODAY)
budget.update!(budgeted_spending: 7_500_000, expected_income: 12_500_000)
budget.budget_categories.each { |bc| bc.update!(budgeted_spending: { food => 1_500_000, lunch => 1_200_000, transport => 600_000, home => 3_500_000, fun => 900_000 }.fetch(bc.category)) }
sari.api_keys.create!(name: "Demo key", key: "demo-key-idr", scopes: [ "read_write" ], source: "web")

# ---------------------------------------------------------------- Calculate everything once

puts "Final sync"
Sync.delete_all
Account.where.not(status: "disabled").order(:name).each { |a| Sync.create!(syncable: a).perform }
failed = Sync.where.not(status: "completed")
abort "#{failed.count} syncs failed: #{failed.first.error}" if failed.any?

counts = [ Entry, Trade, Transfer, Balance, Holding, Tagging, GmailMessage ].map { |model| "#{model.count} #{model.model_name.plural}" }
puts "demo data ready: #{counts.join(', ')}"
