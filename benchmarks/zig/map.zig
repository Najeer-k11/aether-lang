const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

pub fn main(init: std.process.Init) !void {
    var m: std.AutoHashMap(i32, i32) = .init(std.heap.smp_allocator);
    defer m.deinit();
    var x: i64 = 42;
    for (0..5_000_000) |_| {
        x = @mod(x * 1103515245 + 12345, 2147483648);
        const entry = try m.getOrPut(@intCast(@mod(@divTrunc(x, 64), 500_000)));
        if (!entry.found_existing) entry.value_ptr.* = 0;
        entry.value_ptr.* += 1;
    }
    var h: i64 = 0;
    for (0..500_000) |key| h = @mod(h * 31 + (m.get(@intCast(key)) orelse 0), 1_000_000_007);
    try print(init.io, "{d} {d}\n", .{ m.count(), h });
}
