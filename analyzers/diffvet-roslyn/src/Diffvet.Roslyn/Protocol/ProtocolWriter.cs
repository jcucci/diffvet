using System.Text.Json;

namespace Diffvet.Roslyn.Protocol;

public sealed class ProtocolWriter
{
    private readonly TextWriter _output;
    private readonly SemaphoreSlim _gate = new(1, 1);

    public ProtocolWriter(TextWriter output)
    {
        _output = output;
    }

    public async Task WriteAsync<T>(T message, CancellationToken cancellationToken = default)
    {
        var line = JsonSerializer.Serialize(message, ProtocolConstants.JsonOptions);
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            await _output.WriteLineAsync(line.AsMemory(), cancellationToken).ConfigureAwait(false);
            await _output.FlushAsync(cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            _gate.Release();
        }
    }
}
