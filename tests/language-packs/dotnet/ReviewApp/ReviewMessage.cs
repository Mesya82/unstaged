namespace ReviewApp;

public static class ReviewMessage
{
    public static string Render() => ReviewLibrary.Greeting.ExternalGreeting();
}
