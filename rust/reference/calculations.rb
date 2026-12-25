# Prints the calculated totals and chart series as JSON, one value per line so differences are easy to read.
# Started by ./reference capture, inside the reference app.
ActiveRecord::Base.logger = nil

# Amounts are kept as the database stores them: four decimals.
def amount(value)
  value = value.amount if value.is_a?(Money)
  value.nil? ? nil : value.to_d.round(4).to_s("F")
end

def series(series)
  series.values.map { |v| "#{v.date} #{amount(v.value)} (#{amount(v.trend.value)})" }
end

def period_total(total, classification)
  {
    total: amount(total.total),
    categories: total.category_totals.reject { |c| c.total.zero? }.map { |c| [ c.category.name, c.category.parent&.name, amount(c.total), c.weight.to_f.round(6) ] }.sort_by(&:to_s)
  }
end

result = Family.order(:created_at).to_h do |family|
  # A family without a user (the live database has one: "Tokopedia", no accounts) has nothing to calculate.
  user = family.users.first
  next [ "#{family.name} #{family.id}", { skipped: "no users" } ] if user.nil?
  Current.session = user.sessions.new
  Time.zone = family.timezone if family.timezone.present?
  sheet = family.balance_sheet
  income = family.income_statement
  accounts = family.accounts.order(:name, :id)

  periods = Period.all.to_h do |period|
    [ period.key, {
      net_worth: series(sheet.net_worth_series(period: period)),
      income: period_total(income.income_totals(period: period), "income"),
      expense: period_total(income.expense_totals(period: period), "expense"),
      accounts: accounts.to_h { |a| [ "#{a.name} #{a.id}", series(a.balance_series(period: period)) ] }
    } ]
  end

  budgets = family.budgets.order(:start_date).map do |b|
    {
      month: b.start_date, budgeted: amount(b.budgeted_spending), expected_income: amount(b.expected_income),
      allocated: amount(b.allocated_spending), spent: amount(b.actual_spending), available: amount(b.available_to_spend),
      income: amount(b.actual_income),
      categories: b.budget_categories.map { |c| [ c.category.name, amount(c.budgeted_spending), amount(c.actual_spending), amount(c.available_to_spend) ] }.sort_by(&:to_s)
    }
  end

  all = income.totals
  [ "#{family.name} #{family.id}", {
    today: Date.current,
    net_worth: amount(sheet.net_worth),
    groups: sheet.account_groups.map { |g| [ g.name, amount(g.total), g.weight.to_f.round(6), g.accounts.map { |a| [ a.name, amount(a.balance), amount(a.converted_balance) ] } ] },
    all_time: { count: all.transactions_count, income: amount(all.income_money), expense: amount(all.expense_money) },
    typical_month: {
      median_income: amount(income.median_income), median_expense: amount(income.median_expense), average_expense: amount(income.avg_expense),
      categories: family.categories.order(:name, :id).map { |c| [ c.name, amount(income.median_expense(category: c)), amount(income.avg_expense(category: c)) ] }
    },
    periods: periods,
    budgets: budgets,
    portfolios: accounts.select { |a| a.accountable_type == "Investment" }.map { |a| [ a.name, a.current_holdings.map { |h| [ h.ticker, h.qty.to_s, amount(h.amount), h.weight&.to_f&.round(6), amount(h.avg_cost), amount(h.trend&.value) ] } ] }
  } ]
end
puts "RESULT #{JSON.pretty_generate(result)}"
