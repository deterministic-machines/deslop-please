namespace Demo.Queue;

public partial class RunQueue(int limit)
{
    private readonly List<Item> _items = [];

    public int Pushed { get; private set; }

    public event EventHandler? Drained;

    public IReadOnlyList<Item> Items => _items;

    public bool Full => _items.Count >= limit;
}
