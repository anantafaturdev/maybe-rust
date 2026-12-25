# Reference app only. Starts the clock at a fixed moment, so every run sees the same "today"
# and results can be compared later. The clock keeps running, so records stay in order.
offset = ENV["CLOCK_OFFSET"].to_f

unless offset.zero?
  Time.singleton_class.prepend(Module.new do
    define_method(:now) do |**options|
      time = super(**options) + offset
      equal?(::Time) ? time : at(time) # keep the class of subclasses, such as the zip library's
    end
    define_method(:new) { |*args, **options| args.empty? ? now(**options) : super(*args, **options) }
  end)

  Date.singleton_class.prepend(Module.new do
    define_method(:today) { |*| ::Time.now.to_date }
  end)

  DateTime.singleton_class.prepend(Module.new do
    define_method(:now) { |*| ::Time.now.to_datetime }
  end)
end
