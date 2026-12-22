const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

pub fn main(init: std.process.Init) !void {
    const gpa = std.heap.smp_allocator;
    const n: usize = 40_000_000;
    const prime = try gpa.alloc(bool, n);
    defer gpa.free(prime);
    @memset(prime, true);
    prime[0] = false;
    prime[1] = false;
    var i: usize = 2;
    while (i * i < n) : (i += 1) {
        if (prime[i]) {
            var j = i * i;
            while (j < n) : (j += i) prime[j] = false;
        }
    }
    var count: usize = 0;
    for (prime) |p| count += @intFromBool(p);
    try print(init.io, "{d}\n", .{count});
}
