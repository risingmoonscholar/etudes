# Homebrew formula scaffold for etudes.
#
# One binary, `etudes`, built from crates/etudes-cli. sweep, stash, unpack and
# pack are symlinks to it: the binary dispatches on the name it was run as, so each
# behaves exactly as its standalone build does.
#
# Before publishing to a tap:
#   - cut an `etudes-vX.Y.Z` tag and set `tag:` and `revision:` to it;
#   - `brew audit --new --formula ./etudes.rb` and `brew test etudes`.
class Etudes < Formula
  desc "Local-first file tools: sweep, stash, unpack and pack in one binary"
  homepage "https://github.com/risingmoonscholar/etudes"
  url "https://github.com/risingmoonscholar/etudes.git",
      tag:      "etudes-v0.5.5",
      revision: "0000000000000000000000000000000000000000"
  license "Apache-2.0"
  head "https://github.com/risingmoonscholar/etudes.git", branch: "main"

  depends_on "rust" => :build
  depends_on :macos

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/etudes-cli")
    %w[sweep stash unpack pack].each do |tool|
      bin.install_symlink "etudes" => tool
    end
  end

  test do
    assert_match "etudes #{version}", shell_output("#{bin}/etudes --version")
    %w[sweep stash unpack pack].each do |tool|
      assert_match "#{tool} #{version}", shell_output("#{bin}/#{tool} --version")
      assert_match "#{tool} #{version}", shell_output("#{bin}/etudes #{tool} --version")
    end
    shell_output("#{bin}/etudes no-such-command 2>&1", 2)
  end
end
