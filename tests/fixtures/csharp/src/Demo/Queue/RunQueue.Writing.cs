namespace Demo.Queue;

public partial class RunQueue
{
    public List<Item> Writable() => _items;

    public void Push(Item item)
    {
        _items.Add(item);
        Pushed++;
        Drained?.Invoke(this, EventArgs.Empty);
    }
}
