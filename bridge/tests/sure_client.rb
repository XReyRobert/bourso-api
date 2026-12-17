# Execute Sure's unmodified provider outside Rails against the loopback pilot.
require "httparty"
require "active_support/all"
require "ipaddr"
require "base64"
require "logger"

module Provider
end

module SslConfigurable
  def httparty_ssl_options = {}
end

module Rails
  def self.application = self
  def self.config = self
  def self.app_mode = self
  def self.managed? = false
  def self.logger = Logger.new(File::NULL)
end

class SimplefinError < StandardError
  def initialize(message, _kind) = super(message)
end

source = ENV.fetch("SURE_PROVIDER_DIR")
require File.join(source, "network_address")
require File.join(source, "simplefin")

client = Provider::Simplefin.new
token = File.read(ARGV.fetch(0))
raise unless Base64.strict_decode64(token).start_with?("http://127.0.0.1:")
client.validate_setup_token!(token)
url = client.claim_access_url(token)
first = client.get_accounts(url)
raise unless first[:accounts].length == 2 && first[:errlist].empty?
raise unless first[:accounts].all? { |a| first[:connections].any? { |c| a[:conn_id] == c[:conn_id] } }
query = {start_date: Time.utc(2025,1,1), end_date: Time.utc(2025,1,4), pending: true}
a, b = 2.times.map { client.get_accounts(url, **query) }
raise unless a == b && a == first
rows = a[:accounts].first[:transactions]
raise unless rows.map { |t| t[:amount] } == ["-10.00", "-10.00", "43.45"]
raise unless rows.map { |t| t[:id] }.uniq.size == 3
puts "PASS: Sure provider token claim, account discovery and two matching windows"
