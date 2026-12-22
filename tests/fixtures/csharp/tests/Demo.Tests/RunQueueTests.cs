using Demo.Queue;
using Xunit;

namespace Demo.Tests;

public class RunQueueTests
{
    [Fact]
    public async Task FillsUp()
    {
        var queue = new RunQueue(1);
        queue.Writable().Add(new Item(1));
        await Task.Delay(10);
        Assert.True(queue.Full);
    }
}
