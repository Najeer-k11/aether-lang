const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

pub fn main(init: std.process.Init) !void {
    const gpa = std.heap.smp_allocator;
    var x: i64 = 42;
    var v: std.ArrayList(i32) = .empty;
    defer v.deinit(gpa);
    for (0..2_000_000) |_| {
        x = @mod(x * 1103515245 + 12345, 2147483648);
        try v.append(gpa, @intCast(x));
    }
    std.mem.sort(i32, v.items, {}, std.sort.asc(i32));
    var h: i64 = 0;
    for (v.items) |n| h = @mod(h * 31 + n, 1_000_000_007);
    try print(init.io, "{d}\n", .{h});
}
