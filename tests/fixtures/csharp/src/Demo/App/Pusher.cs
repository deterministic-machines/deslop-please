using Demo.Queue;

namespace Demo.App;

public class Pusher
{
    public void Push(RunQueue queue, Item item)
    {
        queue.Drained += (_, _) => { };
        if (queue.Pushed < 10)
            queue.Writable().Add(item);
    }
}
